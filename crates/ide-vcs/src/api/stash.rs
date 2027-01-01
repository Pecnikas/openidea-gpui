//! Stashes.

use super::Repo;
use crate::model::commit::{Stash, StashApplyOutcome, StashApplyResult};
use crate::repo::refs;
use crate::{cli, write};
use ide_core::IdeResult;
use std::path::PathBuf;

impl Repo {
    /// Stash entries, newest (`stash@{0}`) first.
    pub fn stashes(&self) -> IdeResult<Vec<Stash>> {
        let _scope = self.execution_scope();
        refs::stashes(self)
    }

    /// `paths` (absolute) stashes only those files; empty stashes the whole working tree.
    /// `keep_index`: changes already staged stay in the index (and the working tree).
    pub fn stash_push(
        &self,
        message: Option<&str>,
        include_untracked: bool,
        keep_index: bool,
        paths: &[PathBuf],
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        let _stash_lock = write::lock_stashes(self)?;
        write::stash_push(self, message, include_untracked, keep_index, paths)
    }

    /// `reinstate_index`: also restore what was staged when the stash was made.
    pub fn stash_apply(&self, index: u32, pop: bool, reinstate_index: bool) -> IdeResult<StashApplyOutcome> {
        let _scope = self.execution_scope();
        let _stash_lock = write::lock_stashes(self)?;
        write::stash_apply(self, &format!("stash@{{{index}}}"), pop, reinstate_index)
    }

    /// Creates and checks out `branch` at the commit the stash was made on, applies the
    /// stash there (index included) and drops it.
    pub fn stash_branch(&self, index: u32, branch: &str) -> IdeResult<StashApplyOutcome> {
        let _scope = self.execution_scope();
        let _stash_lock = write::lock_stashes(self)?;
        write::stash_branch(self, &format!("stash@{{{index}}}"), branch)
    }

    /// Restores the selected entry. Pop and branch creation remove it only after a successful restore.
    pub fn unstash_selected(
        &self,
        stash: &Stash,
        pop: bool,
        reinstate_index: bool,
        branch: Option<&str>,
    ) -> IdeResult<StashApplyResult> {
        let _scope = self.execution_scope();
        write::unstash_selected(self, stash, pop, reinstate_index, branch)
    }

    /// Removes `stash@{index}` without applying it.
    pub fn stash_drop(&self, index: u32) -> IdeResult<()> {
        let _scope = self.execution_scope();
        let _stash_lock = write::lock_stashes(self)?;
        write::stash_drop(self, index)
    }

    /// Removes the selected stash, returning the position from which it was removed.
    pub fn drop_selected_stash(&self, stash: &Stash) -> IdeResult<u32> {
        let _scope = self.execution_scope();
        write::drop_selected_stash(self, stash)
    }

    /// Removes the repository's stash reflog without changing the index or working files.
    pub fn stash_clear(&self) -> IdeResult<()> {
        let _scope = self.execution_scope();
        let _stash_lock = write::lock_stashes(self)?;
        cli::run(self.root(), &["stash", "clear"], None).map(|_| ())
    }
}
