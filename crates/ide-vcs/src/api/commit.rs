//! Committing and editing commits.

use super::Repo;
use crate::commit::commit_rewrite;
use crate::model::branch::HeadChange;
use crate::model::commit::{CommitNote, CommitOptions, LargeCommitFile, PartialCommitFile};
use crate::model::rebase::{HistoryTip, RewrittenCommit};
use crate::worktree::text_encoding::TextEncoding;
use crate::write;
use crate::write::PendingChange;
use ide_core::{CancellationToken, IdeResult};
use std::path::{Path, PathBuf};

impl Repo {
    /// Commits the index; returns the new HEAD commit id. An empty message with
    /// `amend` keeps the previous message.
    pub fn commit(&self, message: &str, amend: bool, sign_off: bool) -> IdeResult<String> {
        let _scope = self.execution_scope();
        let options = CommitOptions { amend, sign_off, author: None, run_hooks: true, ..Default::default() };
        write::commit(self, message, &options, &|_| Ok(encoding_rs::UTF_8.into()), &CancellationToken::new(), &|_| {})
    }

    /// Commits with the Commit Options popup's choices.
    pub fn commit_with<E: Into<TextEncoding>>(
        &self,
        message: &str,
        options: &CommitOptions,
        encoding: &dyn Fn(&Path) -> IdeResult<E>,
    ) -> IdeResult<String> {
        self.commit_with_cancel(message, options, encoding, &CancellationToken::new(), &|_| {})
    }

    /// [`commit_with`](Self::commit_with) that stops `git commit` and its hooks when `cancel` fires
    /// and passes what a successful commit has to say to `note`.
    pub fn commit_with_cancel<E: Into<TextEncoding>>(
        &self,
        message: &str,
        options: &CommitOptions,
        encoding: &dyn Fn(&Path) -> IdeResult<E>,
        cancel: &CancellationToken,
        note: &dyn Fn(CommitNote),
    ) -> IdeResult<String> {
        let _scope = self.execution_scope();
        write::commit(self, message, options, &|path| encoding(path).map(Into::into), cancel, note)
    }

    /// Appends the commit prepared during a failed earlier Amend.
    pub fn keep_amend_commit(&self, commit: &str) -> IdeResult<String> {
        let _scope = self.execution_scope();
        commit_rewrite::keep_amend(self, commit)
    }

    /// The text a partial commit would put in the index, without changing it.
    pub fn preview_partial_commit<E: Into<TextEncoding>>(
        &self,
        file: &PartialCommitFile,
        encoding: E,
    ) -> IdeResult<String> {
        let relative = self.rel_path(&file.path.0)?;
        write::partial_commit_text(self, &relative, file, encoding.into()).map(|(text, _)| text)
    }

    /// Included paths whose selected content contains CRLF without a Git line-ending policy.
    pub fn commit_crlf_paths<E: Into<TextEncoding>>(
        &self,
        paths: &[PathBuf],
        options: &CommitOptions,
        encoding: &dyn Fn(&Path) -> IdeResult<E>,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<ide_core::IpcPath>> {
        let _scope = self.execution_scope();
        write::commit_crlf_paths(self, paths, options, &|path| encoding(path).map(Into::into), cancel)
    }

    /// Check the selected sources for large files, respecting this repo's Git LFS configuration.
    pub fn commit_large_files<E: Into<TextEncoding>>(
        &self,
        paths: &[PathBuf],
        options: &CommitOptions,
        limit: u64,
        encoding: &dyn Fn(&Path) -> IdeResult<E>,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<LargeCommitFile>> {
        let _scope = self.execution_scope();
        write::commit_large_files(self, paths, options, limit, &|path| encoding(path).map(Into::into), cancel)
    }

    /// What [`Repo::commit_with`] would commit with `options`, file by file, without
    /// committing or touching the index: patches against HEAD, `max_bytes` in all.
    pub fn pending_changes<E: Into<TextEncoding>>(
        &self,
        options: &CommitOptions,
        max_bytes: usize,
        encoding: &dyn Fn(&Path) -> IdeResult<E>,
    ) -> IdeResult<Vec<PendingChange>> {
        let _scope = self.execution_scope();
        write::pending_changes(self, options, max_bytes, &|path| encoding(path).map(Into::into))
    }

    /// Undo Commit: resets the current branch to the parent of `commit` (which must be
    /// HEAD and not a merge) keeping its changes staged; undoing the initial commit
    /// leaves an unborn branch. Returns the undone commit's message.
    pub fn undo_commit(&self, commit: &str) -> IdeResult<String> {
        let _scope = self.execution_scope();
        write::undo_commit(self, commit)
    }

    /// Edit Commit Message without touching the index or the working tree; returns HEAD
    /// before and after.
    pub fn reword(&self, commit: &str, message: &str) -> IdeResult<HeadChange> {
        let _scope = self.execution_scope();
        commit_rewrite::reword(self, commit, message)
    }

    /// Move selected file changes into a new commit immediately after the original.
    pub fn extract_commit_changes(
        &self,
        commit: &str,
        expected_head: &HistoryTip,
        paths: &[PathBuf],
        message: &str,
    ) -> IdeResult<RewrittenCommit> {
        let _scope = self.execution_scope();
        commit_rewrite::extract(self, commit, expected_head, paths, message)
    }

    /// Removes selected file changes from a commit, replaying later commits on the replacement.
    pub fn drop_commit_changes(
        &self,
        commit: &str,
        expected_head: &HistoryTip,
        paths: &[PathBuf],
        cancel: &CancellationToken,
        out: &dyn Fn(String),
    ) -> IdeResult<RewrittenCommit> {
        let _scope = self.execution_scope();
        commit_rewrite::drop_changes(self, commit, expected_head, paths, cancel, out)
    }
}
