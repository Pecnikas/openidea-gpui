//! Merges, rebases and picks, and the conflicts they stop at.

use super::Repo;
use crate::commit::{conflict_resolution, ops};
use crate::log::cherry_pick_plan;
use crate::log::cherry_pick_plan::CherryPickOptions;
use crate::model::conflict::{ConflictSide, MergeSides, MergeVersions};
use crate::model::rebase::{RebaseEntry, ResetMode};
use crate::repo;
use crate::worktree::text_encoding;
use crate::worktree::text_encoding::TextEncoding;
use ide_core::workflow_settings::EmptyCherryPickAction;
use ide_core::{CancellationToken, IdeResult};
use std::path::{Path, PathBuf};

impl Repo {
    // ---- in-progress operations, history rewriting, tags ----

    /// Continues the merge / rebase / cherry-pick / revert in progress; fails while
    /// conflicts are unresolved.
    pub fn continue_operation(&self, cancel: &CancellationToken, on_output: &dyn Fn(String)) -> IdeResult<()> {
        self.continue_operation_with(false, EmptyCherryPickAction::default(), cancel, on_output).map(|_| ())
    }

    /// Stage and Retry: stages the changes of tracked files, then continues.
    pub fn stage_and_continue(&self, cancel: &CancellationToken, on_output: &dyn Fn(String)) -> IdeResult<()> {
        self.continue_operation_with(true, EmptyCherryPickAction::default(), cancel, on_output).map(|_| ())
    }

    /// Continues the operation and reports the number of empty picks handled during it.
    pub fn continue_operation_with(
        &self,
        stage: bool,
        empty_action: EmptyCherryPickAction,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<u32> {
        let _scope = self.execution_scope();
        ops::continue_op(self, stage, |args| {
            cherry_pick_plan::resume(self, args, None, empty_action, cancel, on_output)
        })
    }

    /// Finishes the merge reviewed in the conflict resolver, using its prepared message.
    pub fn finish_merge(
        &self,
        branch: Option<&str>,
        head: &str,
        target: &str,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        ops::finish_merge(self, branch, head, target, cancel, on_output)
    }

    pub fn abort_operation(&self, cancel: &CancellationToken, on_output: &dyn Fn(String)) -> IdeResult<()> {
        self.abort_expected_operation(None, cancel, on_output)
    }

    /// Aborts the operation in progress if it matches the operation the caller confirmed.
    pub fn abort_expected_operation(
        &self,
        expected: Option<&str>,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        ops::abort_op(self, expected, cancel, on_output)
    }

    /// Skips the current commit of a rebase / cherry-pick / revert.
    pub fn skip_operation(&self, cancel: &CancellationToken, on_output: &dyn Fn(String)) -> IdeResult<()> {
        self.skip_operation_with(EmptyCherryPickAction::default(), cancel, on_output).map(|_| ())
    }

    /// Skips the current step and handles empty picks later in the sequence.
    pub fn skip_operation_with(
        &self,
        empty_action: EmptyCherryPickAction,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<u32> {
        let _scope = self.execution_scope();
        ops::skip_op(self, |args| cherry_pick_plan::resume(self, args, None, empty_action, cancel, on_output))
    }

    /// Cherry-picks `commits` in order (oldest first). Stops mid-way on conflicts.
    pub fn cherry_pick(
        &self,
        commits: &[String],
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        self.cherry_pick_with(commits, false, cancel, on_output)
    }

    /// [`Repo::cherry_pick`]; `record_origin` adds "(cherry picked from commit …)" (`-x`).
    pub fn cherry_pick_with(
        &self,
        commits: &[String],
        record_origin: bool,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let options = CherryPickOptions { record_origin, ..Default::default() };
        self.cherry_pick_with_options(commits, options, cancel, on_output).map(|_| ())
    }

    /// Cherry-picks oldest first, adding Git's origin line to the specified commits.
    pub fn cherry_pick_with_origins(
        &self,
        commits: &[String],
        origins: &[String],
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let options = CherryPickOptions { record_origin_for: origins, ..Default::default() };
        self.cherry_pick_with_options(commits, options, cancel, on_output).map(|_| ())
    }

    /// Cherry-picks oldest first and reports the number of empty picks handled.
    pub fn cherry_pick_with_options(
        &self,
        commits: &[String],
        options: CherryPickOptions<'_>,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<u32> {
        let _scope = self.execution_scope();
        cherry_pick_plan::start(self, commits, options, cancel, on_output)
    }

    /// Reverts `commits` in order (newest first) with git's default messages.
    pub fn revert(&self, commits: &[String], cancel: &CancellationToken, on_output: &dyn Fn(String)) -> IdeResult<()> {
        let _scope = self.execution_scope();
        ops::revert(self, commits, cancel, on_output)
    }

    /// Interactive rebase of `base..HEAD` (`None`: from the root) following `entries`,
    /// oldest first. Local changes are stashed and restored. Stops (leaving the rebase in
    /// progress) on conflicts and at `Edit` entries.
    pub fn interactive_rebase(
        &self,
        base: Option<&str>,
        entries: &[RebaseEntry],
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        ops::interactive_rebase(self, base, entries, cancel, on_output)
    }

    /// Moves the current branch to `commit` (`git reset --<mode>`).
    pub fn reset(
        &self,
        commit: &str,
        mode: ResetMode,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        ops::reset(self, commit, mode, cancel, on_output)
    }

    /// Who is on each side of the conflicts of the operation in progress.
    pub fn merge_sides(&self) -> IdeResult<MergeSides> {
        let _scope = self.execution_scope();
        ops::merge_sides(self)
    }

    /// Files with saved resolutions from an ongoing Git operation.
    pub fn resolved_conflicts(&self) -> IdeResult<Vec<PathBuf>> {
        let _scope = self.execution_scope();
        conflict_resolution::resolved_paths(self)
    }

    /// Restores the original conflict stages and worktree contents for resolved files.
    pub fn revert_resolved_conflicts(&self, paths: &[PathBuf]) -> IdeResult<()> {
        let _scope = self.execution_scope();
        conflict_resolution::revert_resolved(self, paths)
    }

    /// Resolves each selected path using the chosen index stage, including its mode or deletion.
    pub fn accept_conflict_side(&self, paths: &[PathBuf], side: ConflictSide) -> IdeResult<()> {
        let _scope = self.execution_scope();
        conflict_resolution::accept_side(self, paths, side)
    }

    /// The versions of a conflicted file with the user's work as `ours`, as IDEA's merge
    /// dialog shows them (sides swapped during a rebase).
    pub fn merge_versions(&self, path: &Path, encoding: impl Into<TextEncoding>) -> IdeResult<MergeVersions> {
        let encoding = encoding.into();
        let _scope = self.execution_scope();
        let sides = self.merge_sides()?;
        let blobs = self.conflict_blobs(path)?;
        if blobs.iter().flatten().any(|bytes| text_encoding::is_binary(bytes, encoding)) {
            return Ok(MergeVersions { binary: true, base: None, ours: None, theirs: None, sides, merged: None });
        }
        let [base, ours, theirs] = decode_conflict_blobs(blobs, encoding);
        let (ours, theirs) = if sides.reversed { (theirs, ours) } else { (ours, theirs) };
        let merged = match (&ours, &theirs) {
            (Some(o), Some(t)) => Some(ops::merge_file(self, o, base.as_deref().unwrap_or(""), t)?),
            _ => None,
        };
        Ok(MergeVersions { binary: false, base, ours, theirs, sides, merged })
    }

    /// For conflict resolution: (base, ours, theirs) versions of a conflicted file.
    pub fn conflict_versions(
        &self,
        path: &Path,
        encoding: impl Into<TextEncoding>,
    ) -> IdeResult<(Option<String>, Option<String>, Option<String>)> {
        let _scope = self.execution_scope();
        let [base, ours, theirs] = decode_conflict_blobs(self.conflict_blobs(path)?, encoding.into());
        Ok((base, ours, theirs))
    }

    fn conflict_blobs(&self, path: &Path) -> IdeResult<[Option<Vec<u8>>; 3]> {
        let rel = self.rel_path(path)?;
        let repo = self.gix()?;
        let stage = |revision| repo::blob_at(&repo, &rel, revision);
        Ok([stage(":1")?, stage(":2")?, stage(":3")?])
    }
}

fn decode_conflict_blobs(blobs: [Option<Vec<u8>>; 3], encoding: TextEncoding) -> [Option<String>; 3] {
    blobs.map(|blob| blob.map(|bytes| text_encoding::decode(&bytes, encoding).into_owned()))
}
