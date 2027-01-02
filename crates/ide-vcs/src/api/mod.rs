//! [`Repo`]: everything the IDE asks of one repository.

mod branch;
mod commit;
#[cfg(test)]
mod commit_subject_tests;
mod execution;
mod log;
mod operation;
mod patch;
mod remote;
mod stash;
mod worktree;

use crate::changelist::shelf;
use crate::cli::execution::{ExecutionScope, opening_git_executable};
use crate::commit::{commit_rewrite, preserve};
use crate::log::{blame, history, log_index, ref_decorations};
use crate::model::branch::BranchInfo;
use crate::model::status::LineHunk;
use crate::remote::incoming;
use crate::repo::refs;
use crate::worktree::{diff, status};
use crate::{cli, repo};
use ide_core::ignored::IgnoredNames;
use ide_core::{IdeError, IdeResult};
use std::path::{Path, PathBuf};

/// Creates an empty repository in `dir` (`git init`).
pub fn init(dir: &Path) -> IdeResult<()> {
    let _scope = ExecutionScope::enter_with(true, opening_git_executable());
    // Writing the first `HEAD` runs the `reference-transaction` hook of a `.git` that was already there.
    cli::run(dir, &["-c", &cli::no_hooks(), "init", "-q"], None).map(|_| ())
}

/// Whether git knows who would author a commit made in `dir` (`git var GIT_COMMITTER_IDENT`).
pub fn committer_identity_known(dir: &Path) -> bool {
    let _scope = ExecutionScope::enter_with(true, opening_git_executable());
    cli::run_raw(dir, &["var", "GIT_COMMITTER_IDENT"], None).is_ok_and(|o| o.code == Some(0))
}

/// Checks a complete reference name using Git's reference naming rules.
pub fn is_valid_reference_name(reference: &str) -> bool {
    gix::validate::reference::name(reference.into()).is_ok()
}

/// Whether `id` is a complete hexadecimal Git object ID.
pub fn is_full_commit_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Line hunks of `new_text` against `old_text` (CRLF-normalised, Histogram diff), in the
/// order [`build_partial_patch`] indexes them.
pub fn diff_hunks(old_text: &str, new_text: &str) -> Vec<LineHunk> {
    diff::line_hunks(old_text, new_text)
}

/// An open git repository (worktree). Cheap to keep around; all reads re-check the
/// on-disk state, so it never needs to be reopened after external changes.
pub struct Repo {
    pub(crate) execution_allowed: std::sync::atomic::AtomicBool,
    pub(crate) git_executable: std::sync::RwLock<Option<std::sync::Arc<Path>>>,
    pub(crate) root: PathBuf,
    pub(crate) git_dir: PathBuf,
    pub(crate) inner: std::sync::Mutex<repo::Cache>,
    pub(crate) ignored: std::sync::RwLock<IgnoredNames>,
    /// Working-tree status from `git status` instead of gitoxide.
    pub(crate) cli_status: std::sync::atomic::AtomicBool,
    /// Untracked folders the last full status named as a whole.
    pub(crate) untracked_folders: std::sync::RwLock<Vec<String>>,
    /// Set once the worktree or its git directory is no longer valid so callers stop retrying it.
    pub(crate) stale: std::sync::atomic::AtomicBool,
    pub(crate) automatic_shelf: std::sync::RwLock<Option<shelf::AutomaticShelf>>,
    pub(crate) log_index: std::sync::Mutex<log_index::LogIndex>,
    pub(crate) ref_decorations: std::sync::Mutex<ref_decorations::RefDecorations>,
    pub(crate) log_signatures: std::sync::Mutex<history::LogSignatureCache>,
    pub(crate) conflict_mutation: std::sync::Mutex<()>,
    pub(crate) amend_recovery: std::sync::Mutex<Option<commit_rewrite::PendingAmend>>,
    pub(crate) incoming_observations: std::sync::Mutex<incoming::IncomingObservations>,
    pub(crate) blames: blame::BlameCache,
    /// [`Repo::mailmap_files`], until a config file changes.
    pub(crate) mailmaps: std::sync::Mutex<Option<Vec<PathBuf>>>,
    /// A watcher saw an edit, even if size and mtime are unchanged. Never block it on a Log walk.
    pub(crate) mailmap_dirty: std::sync::atomic::AtomicBool,
    /// CR flag and CRLF-normalized hash of worktree files already read for the status check.
    pub(crate) line_endings: std::sync::Mutex<status::LineEndingCache>,
}

impl Repo {
    /// Uses the project's Shelf for automatic preservation when configured by the host.
    pub fn set_automatic_shelf(&self, directory: Option<PathBuf>, changelist_root: Option<PathBuf>) {
        *self.automatic_shelf.write().unwrap_or_else(|poison| poison.into_inner()) =
            directory.map(|directory| shelf::AutomaticShelf { directory, changelist_root });
    }

    /// Restores this batch's pending Shelf after its repository commands have returned.
    pub fn finish_shelf_batch(&self, batch: &str) -> IdeResult<()> {
        let _scope = self.execution_scope();
        preserve::finish_batch(self, batch)
    }

    /// Discovers the repository containing `path`; `Ok(None)` when not under git. The
    /// repository is in Restricted Mode until [`Repo::set_execution_allowed`] says otherwise.
    pub fn discover(path: &Path) -> IdeResult<Option<Self>> {
        repo::discover(path)
    }

    /// The worktree root.
    pub fn root(&self) -> &Path {
        let _scope = self.execution_scope();
        &self.root
    }

    /// Whether this repository's worktree or git directory has been detected as missing/invalid.
    pub fn is_stale(&self) -> bool {
        self.stale.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether the full object ID identifies a commit in this repository.
    pub fn contains_commit_id(&self, id: &str) -> IdeResult<bool> {
        let _scope = self.execution_scope();
        let id = gix::ObjectId::from_hex(id.as_bytes()).map_err(repo::gx)?;
        let gix_repo = self.gix()?;
        if id.kind() != gix_repo.object_hash() {
            return Ok(false);
        }
        Ok(gix_repo.try_find_header(id).map_err(repo::gx)?.is_some_and(|h| h.kind() == gix::object::Kind::Commit))
    }

    /// The commit's subject (`git log --format=%s`), or `None` when `id` is not a commit in this repository.
    pub fn commit_subject(&self, id: &str) -> IdeResult<Option<String>> {
        use gix::bstr::ByteSlice;
        let _scope = self.execution_scope();
        let id = gix::ObjectId::from_hex(id.as_bytes()).map_err(repo::gx)?;
        let gix_repo = self.gix()?;
        if id.kind() != gix_repo.object_hash() {
            return Ok(None);
        }
        if !gix_repo.try_find_header(id).map_err(repo::gx)?.is_some_and(|h| h.kind() == gix::object::Kind::Commit) {
            return Ok(None);
        }
        let Some(object) = gix_repo.try_find_object(id).map_err(repo::gx)? else {
            return Ok(None);
        };
        if object.kind != gix::object::Kind::Commit {
            return Ok(None);
        }
        let commit = object.into_commit();
        let encoding = repo::commit_encoding(&commit);
        let message = repo::commit_text(commit.message_raw_sloppy(), encoding);
        Ok(Some(log_index::subject(message.as_bytes().as_bstr())))
    }

    /// git's own folders for this worktree: its git dir and the common one (they differ for a
    /// linked worktree, whose `.git` file points into the main repository).
    pub fn metadata_dirs(&self) -> IdeResult<[PathBuf; 2]> {
        let _scope = self.execution_scope();
        Ok([self.git_dir.clone(), repo::absolute(self.gix()?.common_dir())?])
    }

    pub fn review_ignored(&self, path: &Path) -> IdeResult<bool> {
        let _scope = self.execution_scope();
        let rel = self.rel_path(path)?;
        if self.ignored.read().unwrap_or_else(|p| p.into_inner()).is_ignored_path(&rel) {
            return Ok(true);
        }
        let result = cli::run_raw(self.root(), &["check-ignore", "--no-index", "-q", "--", &format!("./{rel}")], None)?;
        Ok(result.code != Some(1))
    }

    pub fn head_operation(&self, before: Option<&str>, after: Option<&str>) -> Option<String> {
        let _scope = self.execution_scope();
        let repo = self.gix().ok()?;
        let reference = repo.try_find_reference("HEAD").ok()??;
        let mut platform = reference.log_iter();
        let mut lines = platform.rev().ok()??;
        let line = lines.next()?.ok()?;
        if line.new_oid != after? || before.is_some_and(|id| line.previous_oid != id) {
            return None;
        }
        Some(line.message.to_string())
    }

    /// Untracked files with one of these names (or under such a folder) are not reported.
    pub fn set_ignored_names(&self, names: IgnoredNames) {
        let _scope = self.execution_scope();
        *self.ignored.write().unwrap_or_else(|p| p.into_inner()) = names;
    }

    /// Read the working-tree status with `git status` rather than in process: for file systems
    /// (encryption or protection layers) whose metadata only the system git reads correctly.
    pub fn set_cli_status(&self, on: bool) {
        self.cli_status.store(on, std::sync::atomic::Ordering::Release);
    }

    pub fn branch_info(&self) -> IdeResult<BranchInfo> {
        let _scope = self.execution_scope();
        refs::branch_info(self)
    }

    /// Current branch (short name; `None` when detached) and HEAD commit, without
    /// upstream tracking (cheap enough to call for every repository on each refresh).
    pub fn head(&self) -> IdeResult<(Option<String>, Option<String>)> {
        let _scope = self.execution_scope();
        refs::head(&self.gix()?)
    }

    /// Merge / rebase / cherry-pick… in progress (cheap: no ref walking).
    pub fn operation(&self) -> IdeResult<Option<String>> {
        let _scope = self.execution_scope();
        Ok(refs::operation(&self.gix()?))
    }

    /// Whether Git is running an interactive rebase in this worktree.
    pub fn is_interactive_rebase(&self) -> bool {
        refs::rebase_dir(&self.git_dir).is_some_and(|dir| dir.join("interactive").is_file())
    }

    /// `git config --get <key>` (all scopes); `None` when unset.
    pub fn config_get(&self, key: &str) -> IdeResult<Option<String>> {
        let _scope = self.execution_scope();
        let out = cli::run_raw(&self.root, &["config", "--get", key], None)?;
        Ok((out.code == Some(0)).then(|| out.stdout_str().trim().to_string()))
    }

    /// Reads a boolean in Git's own config syntax, including implicit true.
    pub fn config_get_bool(&self, key: &str) -> IdeResult<Option<bool>> {
        let _scope = self.execution_scope();
        let args = ["config", "--type=bool", "--get", "--", key];
        let out = cli::run_raw(&self.root, &args, None)?;
        match (out.code, out.stdout_str().trim()) {
            (Some(0), "true") => Ok(Some(true)),
            (Some(0), "false") => Ok(Some(false)),
            (Some(1), _) if out.stderr.is_empty() => Ok(None),
            _ => Err(cli::failure(&args, &out.stderr, &out.stdout, out.code)),
        }
    }

    /// Sets `user.name` and `user.email` for commits: in this repository's config, or in the
    /// user's global one (`global`).
    pub fn set_user_identity(&self, name: &str, email: &str, global: bool) -> IdeResult<()> {
        let _scope = self.execution_scope();
        let scope = if global { "--global" } else { "--local" };
        for (key, value) in [("user.name", name.trim()), ("user.email", email.trim())] {
            if value.is_empty() {
                return Err(IdeError::invalid(format!("{key} must not be empty")));
            }
            cli::run(&self.root, &["config", scope, key, value], None)?;
        }
        Ok(())
    }
}
