//! History, blame and comparisons.

use super::Repo;
use crate::commit::ops;
use crate::log::{block_history, history};
use crate::model::history::{
    BlameLine, BlockHistory, BlockHistoryAnchor, BlockHistorySummary, BlockRevision, BlockRevisionSpot, Commit,
    LogDetails, LogQuery,
};
use crate::model::status::{ChangedFile, FileLineStats, RevisionChange};
use crate::worktree::text_encoding::TextEncoding;
use crate::{cli, repo, write};
use ide_core::workflow_settings::GitAnnotateSettings;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::{Path, PathBuf};
use std::time::Instant;

impl Repo {
    /// One entry per line of the current text (`current_text`, or the file on disk).
    /// Lines not yet committed carry an all-zero commit id and author "Not Committed Yet".
    /// `revision` is the history to blame against (default `HEAD`); the merge view
    /// blames each side pane on the branch it belongs to (e.g. `MERGE_HEAD`).
    pub fn blame(
        &self,
        path: &Path,
        current_text: Option<&str>,
        revision: Option<&str>,
        encoding: impl Into<TextEncoding>,
    ) -> IdeResult<Vec<BlameLine>> {
        self.blame_with_options(
            path,
            current_text,
            revision,
            encoding.into(),
            GitAnnotateSettings { ignore_whitespace: false, ..GitAnnotateSettings::default() },
        )
    }

    pub fn blame_with_options(
        &self,
        path: &Path,
        current_text: Option<&str>,
        revision: Option<&str>,
        encoding: TextEncoding,
        options: GitAnnotateSettings,
    ) -> IdeResult<Vec<BlameLine>> {
        let _scope = self.execution_scope();
        write::blame(self, path, current_text, revision, encoding, options)
    }

    /// Drops the revision blames kept for edited text when `changed` touches what they depend
    /// on: this repository's Git metadata (HEAD, index, refs, config), a `.mailmap`, a
    /// `.gitattributes` or the file `blame.ignoreRevsFile` names.
    pub fn forget_blames_on_change(&self, changed: &[PathBuf]) {
        let _scope = self.execution_scope();
        if !self.blames.is_empty() && write::blame_inputs_changed(self, changed) {
            self.blames.forget();
        }
    }

    /// The mailmaps Git reads for this worktree (`.mailmap` at its root and, outside Restricted
    /// Mode, the file `mailmap.file` names), with their folders resolved as watchers report paths.
    /// Either may not exist.
    pub fn mailmap_files(&self) -> Vec<PathBuf> {
        let mut cached = self.mailmaps.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(files) = &*cached {
            return files.clone();
        }
        let Ok(repo) = self.gix() else { return Vec::new() };
        let canonical =
            |file: PathBuf| match (file.parent().and_then(|dir| dunce::canonicalize(dir).ok()), file.file_name()) {
                (Some(dir), Some(name)) => dir.join(name),
                _ => file,
            };
        let mut files = write::mailmap_files(self, &repo);
        if !self.execution_allowed.load(std::sync::atomic::Ordering::Acquire) {
            files.truncate(1);
        }
        let mut files: Vec<_> = files.into_iter().map(canonical).collect();
        // Git follows symlinks for mailmap.file only. Watch both a replaced link and its target.
        if let Some(file) = files.get(1)
            && let Ok(target) = dunce::canonicalize(file)
            && target != *file
        {
            files.push(target);
        }
        *cached = Some(files.clone());
        files
    }

    /// Whether `changed` touches a mailmap of [`Self::mailmap_files`]: commits already listed then
    /// show other authors, and the User filter matches other commits. A changed config file
    /// makes the next call read `mailmap.file` again.
    pub fn mailmap_changed(&self, changed: &[PathBuf]) -> bool {
        // A config that names another `mailmap.file` changes the authors as an edit would.
        let config = changed.iter().any(|p| p.file_name().is_some_and(|n| n == "config" || n == "config.worktree"));
        let before = if config { self.mailmaps.lock().unwrap_or_else(|p| p.into_inner()).take() } else { None };
        let renamed = before.is_some_and(|before| before != self.mailmap_files());
        let files = self.mailmap_files();
        if !renamed && !files.iter().any(|file| changed.contains(file)) {
            return false;
        }
        if files.get(1).is_some_and(|file| changed.contains(file)) {
            *self.mailmaps.lock().unwrap_or_else(|p| p.into_inner()) = None;
        }
        self.mailmap_dirty.store(true, std::sync::atomic::Ordering::Release);
        true
    }

    /// Adds `commit` to the list `blame.ignoreRevsFile` names, so annotate skips it; with none
    /// configured, to `.git-blame-ignore-revs` at the worktree root, which the local config then names.
    pub fn ignore_blame_revision(&self, commit: &str) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::ignore_blame_revision(self, commit)
    }

    /// History for Selection: commits that changed `lines` (0-based, inclusive, of the
    /// current text: `current_text`, or the file on disk), mapped to HEAD's lines first.
    pub fn block_history(
        &self,
        path: &Path,
        current_text: Option<&str>,
        lines: (u32, u32),
        encoding: impl Into<TextEncoding>,
        cancel: &CancellationToken,
    ) -> IdeResult<BlockHistory> {
        let encoding = encoding.into();
        let _scope = self.execution_scope();
        block_history::block_history(self, path, current_text, lines, encoding, cancel)
    }

    /// History for Selection summary: streams `git log -L` once, returning the initial diff
    /// batch (or all diffs while within the inline byte budget) plus headers and spots for
    /// any remaining revisions.
    pub fn block_history_summary(
        &self,
        path: &Path,
        current_text: Option<&str>,
        lines: (u32, u32),
        encoding: impl Into<TextEncoding>,
        cancel: &CancellationToken,
    ) -> IdeResult<BlockHistorySummary> {
        let _scope = self.execution_scope();
        block_history::summary(self, path, current_text, lines, encoding.into(), cancel)
    }

    /// Diffs for up to four revisions starting at `index` from `anchor`.
    pub fn block_history_revisions(
        &self,
        path: &Path,
        anchor: &BlockHistoryAnchor,
        index: u32,
        commits: &[String],
        encoding: impl Into<TextEncoding>,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<BlockRevision>> {
        let _scope = self.execution_scope();
        block_history::revisions(self, path, anchor, index, commits, encoding.into(), cancel)
    }

    /// Diffs for up to four revisions from their spots, each read starting at its own
    /// commit: the same diffs as [`Self::block_history_revisions`] in constant time.
    pub fn block_history_revisions_at(
        &self,
        spots: &[BlockRevisionSpot],
        encoding: impl Into<TextEncoding>,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<BlockRevision>> {
        let _scope = self.execution_scope();
        block_history::revisions_at(self, spots, encoding.into(), cancel)
    }

    /// Commits newest-first in topological order (children before parents).
    ///
    /// `branch` is any revision; when absent, HEAD plus all local and remote branches are
    /// walked. `path` limits to commits touching the path (file or directory), `author`
    /// matches name or email and `text` the message (both case-insensitive substrings).
    /// `skip`/`limit` paginate over the filtered result; `limit == 0` means no limit.
    /// `refs` decorations are `HEAD`, branch names (`main`, `origin/main`) and `tag: <name>`.
    pub fn log(&self, query: &LogQuery) -> IdeResult<Vec<Commit>> {
        let _scope = self.execution_scope();
        history::log(self, query, &CancellationToken::new())
    }

    pub fn log_cancellable(&self, query: &LogQuery, cancel: &CancellationToken) -> IdeResult<Vec<Commit>> {
        let _scope = self.execution_scope();
        history::log(self, query, cancel)
    }

    /// Commits unique to `source` that have no equivalent on `target`; `None` if a ref is absent.
    pub fn not_cherry_picked(
        &self,
        source: &str,
        target: &str,
        cancel: &CancellationToken,
    ) -> IdeResult<Option<Vec<String>>> {
        let _scope = self.execution_scope();
        history::not_cherry_picked(self, source, target, cancel)
    }

    /// Enables the disposable, content-addressed log cache outside the worktree.
    pub fn enable_log_index(&self, cache_dir: &Path) {
        // All worktrees of one repository share the commit database, so the cache is keyed by
        // the common directory: for a linked worktree `git_dir` is `<main>/.git/worktrees/<name>`.
        // Git writes its resolved path into a linked worktree, the main one is opened as given.
        let dir =
            self.gix().and_then(|repo| repo::absolute(repo.common_dir())).unwrap_or_else(|_| self.git_dir.clone());
        let dir = dunce::canonicalize(&dir).unwrap_or(dir);
        let key = blake3::hash(dir.to_string_lossy().as_bytes()).to_hex().to_string();
        self.log_index.lock().unwrap_or_else(|p| p.into_inner()).open(&cache_dir.join(key));
    }

    /// Reference names and peeled commit ids, including tags and detached HEAD.
    pub fn log_refs(&self) -> IdeResult<std::collections::BTreeMap<String, String>> {
        let repo = self.gix()?;
        let (decorations, _, _) = self.ref_decorations(&repo)?;
        let mut refs = std::collections::BTreeMap::new();
        for (id, names) in decorations.iter() {
            let id = id.to_string();
            for name in names {
                refs.insert(name.clone(), id.clone());
            }
        }
        Ok(refs)
    }

    pub fn log_users(&self) -> IdeResult<Vec<String>> {
        let _scope = self.execution_scope();
        // `%aN <%aE>`: the User filter lists mailmap-mapped identities, so one canonical entry
        // covers all name variants of the same person. Newest first: the filter names a person
        // by the identity they last committed with.
        let [c, utf8] = cli::UTF8_LOG_OUTPUT;
        let out = cli::run(self.root(), &[c, utf8, "log", "--all", "--date-order", "--format=%aN <%aE>"], None)?;
        let mut seen = std::collections::HashSet::new();
        Ok(out.stdout_str().lines().filter(|line| !line.is_empty() && seen.insert(*line)).map(str::to_string).collect())
    }

    pub fn log_details(&self, revision: &str) -> IdeResult<LogDetails> {
        self.log_details_cancellable(revision, &CancellationToken::new())
    }

    pub fn log_details_cancellable(&self, revision: &str, cancel: &CancellationToken) -> IdeResult<LogDetails> {
        self.log_details_batch_cancellable(&[revision.to_string()], cancel)?
            .into_iter()
            .next()
            .ok_or_else(|| IdeError::not_found("commit not found"))
    }

    pub fn invalidate_log_signatures(&self) {
        self.log_signatures.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    pub fn log_details_batch_cancellable(
        &self,
        revisions: &[String],
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<LogDetails>> {
        let _scope = self.execution_scope();
        let allowed = crate::cli::execution::execution_allowed();
        let repo = self.gix()?;
        let shallow: std::collections::HashSet<gix::ObjectId> =
            repo.shallow_commits().map_err(repo::gx)?.map(|ids| ids.iter().copied().collect()).unwrap_or_default();
        let mut out = Vec::with_capacity(revisions.len());
        let mut commit_ids = Vec::with_capacity(revisions.len());
        let mut verify = std::collections::HashSet::new();
        let mut uncached = Vec::new();
        let now = Instant::now();
        let generation = self.log_signatures.lock().unwrap_or_else(|p| p.into_inner()).generation;
        for revision in revisions {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            let object = repo
                .find_object(repo::resolve(&repo, revision)?)
                .map_err(repo::gx)?
                .peel_to_commit()
                .map_err(repo::gx)?;
            let commit_id = object.id;
            commit_ids.push(commit_id);
            let end = object.data.windows(2).position(|s| s == b"\n\n").unwrap_or(object.data.len());
            let headers = &object.data[..end];
            let signed = headers.windows(8).any(|s| s == b"\ngpgsig " || s == b"\ngpgsig-");
            let message = self.log_index.lock().unwrap_or_else(|p| p.into_inner()).message(&repo, commit_id)?;
            let mut details = LogDetails {
                message,
                containing_branches: Vec::new(),
                signature: if signed { "E" } else { "N" }.into(),
                signer: String::new(),
                key: String::new(),
                fingerprint: String::new(),
            };
            if allowed && signed {
                let cache = self.log_signatures.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(signature) = cache.get(&commit_id, now) {
                    signature.apply(&mut details);
                } else {
                    verify.insert(commit_id);
                    uncached.push(out.len());
                }
            }
            out.push(details);
        }
        let checked_at = Instant::now();
        let signatures = history::log_signatures(self.root(), &verify, cancel)?;
        for i in uncached {
            if let Some(signature) = signatures.get(&commit_ids[i]) {
                signature.apply(&mut out[i]);
            }
        }
        self.log_signatures.lock().unwrap_or_else(|p| p.into_inner()).store(generation, checked_at, signatures);
        let branches_per_commit = {
            let mut index = self.log_index.lock().unwrap_or_else(|p| p.into_inner());
            let res = index.containing_branches_batch(&repo, &commit_ids, &shallow, cancel)?;
            index.flush();
            res
        };
        for (details, branches) in out.iter_mut().zip(branches_per_commit) {
            details.containing_branches = branches;
        }
        Ok(out)
    }

    /// Lists one immutable revision directory. Directory names end in `/`.
    pub fn revision_children(&self, revision: &str, directory: &str) -> IdeResult<Vec<String>> {
        let _scope = self.execution_scope();
        let repo = self.gix()?;
        let id = repo::resolve(&repo, revision)?.to_string();
        let directory = self.rel_path(std::path::Path::new(directory))?;
        let tree = if directory.is_empty() { id } else { format!("{id}:{directory}") };
        let out = cli::run(self.root(), &["ls-tree", "-z", "--", &tree], None)?;
        Ok(out
            .stdout
            .split(|b| *b == 0)
            .filter_map(|line| {
                let split = line.iter().position(|b| *b == b'\t')?;
                let name = String::from_utf8_lossy(&line[split + 1..]);
                let dir = line.starts_with(b"040000 ");
                Some(format!(
                    "{}{name}{}",
                    if directory.is_empty() { String::new() } else { format!("{directory}/") },
                    if dir { "/" } else { "" }
                ))
            })
            .collect())
    }

    pub fn revision_files(&self, revision: &str) -> IdeResult<Vec<String>> {
        let _scope = self.execution_scope();
        let repo = self.gix()?;
        let id = repo::resolve(&repo, revision)?.to_string();
        let out = cli::run(self.root(), &["ls-tree", "-r", "-z", "--name-only", "--", &id], None)?;
        Ok(out
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect())
    }

    /// Files changed by `commit` relative to its first parent (renames detected).
    pub fn commit_files(&self, commit: &str) -> IdeResult<Vec<ChangedFile>> {
        let _scope = self.execution_scope();
        history::commit_files(self, commit)
    }

    /// What `commit` did to the one file `path`, as `commit_files` lists it; `None` when it left
    /// the file as it was. Does not read the commit's other changes.
    pub fn commit_file_change(&self, commit: &str, path: &str) -> IdeResult<Option<ChangedFile>> {
        let _scope = self.execution_scope();
        history::commit_file_change(self, commit, path)
    }

    /// Combined changes of several commits (oldest first): per file, before the first commit
    /// that touched it ↔ after the last one (IDEA's multi-commit Git Log selection).
    pub fn commits_changes(&self, commits: &[String]) -> IdeResult<Vec<RevisionChange>> {
        let _scope = self.execution_scope();
        history::commits_changes(self, commits)
    }

    /// The combined changes of a selection whose display order can differ from history.
    pub fn commit_selection_changes(
        &self,
        commits: &[String],
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<RevisionChange>> {
        let _scope = self.execution_scope();
        history::commit_selection_changes(self, commits, cancel)
    }

    /// Files that differ between revisions `from` and `to`.
    pub fn diff_revisions(&self, from: &str, to: &str) -> IdeResult<Vec<ChangedFile>> {
        let _scope = self.execution_scope();
        ops::diff_revisions(self, from, to)
    }

    /// Added and deleted lines between `from` and `to`. `paths` limits the diff to those
    /// repository-relative paths (both names of a rename); empty diffs every file.
    pub fn diff_numstat(&self, from: &str, to: &str, paths: &[String]) -> IdeResult<Vec<FileLineStats>> {
        let _scope = self.execution_scope();
        ops::diff_numstat(self, from, to, paths)
    }

    /// Tracked files whose working-tree content differs from `rev`.
    pub fn diff_with_worktree(&self, rev: &str) -> IdeResult<Vec<ChangedFile>> {
        let _scope = self.execution_scope();
        ops::diff_with_worktree(self, rev)
    }

    /// `(repo-relative path, added lines, deleted lines)` of the tracked files whose
    /// working-tree content differs from `rev`.
    pub fn numstat_with_worktree(&self, rev: &str) -> IdeResult<Vec<(String, u32, u32)>> {
        let _scope = self.execution_scope();
        ops::numstat_with_worktree(self, rev)
    }
}
