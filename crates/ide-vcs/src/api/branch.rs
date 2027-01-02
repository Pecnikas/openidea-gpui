//! Branches, tags and resets.

use super::Repo;
use crate::commit::ops;
use crate::model::branch::{
    Branch, BranchCreation, BranchCreationOutcome, BranchUpdate, CheckoutOptions, CheckoutOutcome, DeletedBranch,
    DeletedTag,
};
use crate::model::rebase::{BranchRebasePlan, CheckoutRebasePlan, HistoryTip};
use crate::write;
use ide_core::workflow_settings::FetchTagsMode;
use ide_core::{CancellationToken, IdeError, IdeResult};

impl Repo {
    /// Local and remote branches; the current branch first, then most recent first.
    pub fn branches(&self) -> IdeResult<Vec<Branch>> {
        let _scope = self.execution_scope();
        let repo = self.gix()?;
        self.cached_branches(&repo)
    }

    /// Switches to `branch`. With `create`, creates it at HEAD. Without, a remote branch
    /// (`origin/x`) gets a local tracking branch and any other revision is checked out
    /// detached.
    pub fn checkout(&self, branch: &str, create: bool) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::checkout(self, branch, create)
    }

    /// Switches to the local branch `name` at `tip`, a commit that was fetched (a pull request's): creates the
    /// branch there, or fast-forwards the one that exists. `upstream`, a remote (or URL) and the full name of a
    /// ref there, is recorded for a branch that has none.
    pub fn switch_to_fetched(&self, name: &str, tip: &str, upstream: (&str, &str)) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::switch_to_fetched(self, name, tip, upstream)
    }

    /// The name of the branch that is checked out; `None` when HEAD is detached.
    pub fn current_branch(&self) -> IdeResult<Option<String>> {
        let _scope = self.execution_scope();
        let out = crate::cli::run_raw(self.root(), &["symbolic-ref", "-q", "--short", "HEAD"], None)?;
        Ok((out.code == Some(0)).then(|| out.stdout_str().trim().to_owned()).filter(|name| !name.is_empty()))
    }

    /// [`Repo::checkout`] as IDEA does it: local changes in the way are reported (or
    /// stashed / discarded per `options.mode`), and a remote branch whose local namesake
    /// is behind fast-forwards that branch, while one that is ahead is reported (or
    /// rebased / reset per `options.diverged`).
    pub fn checkout_with(&self, branch: &str, create: bool, options: &CheckoutOptions) -> IdeResult<CheckoutOutcome> {
        let _scope = self.execution_scope();
        write::checkout_with(self, branch, create, options)
    }

    /// Finds tracked local changes that may block a switch to `branch` without changing HEAD,
    /// the index, or the worktree.
    pub fn checkout_affected_files(&self, branch: &str) -> IdeResult<Vec<String>> {
        let _scope = self.execution_scope();
        write::checkout_affected_files(self, branch)
    }

    /// Creates branch `name` at `start` (default HEAD), optionally switching to it. A
    /// remote-tracking start point (`origin/x`) becomes the new branch's upstream.
    pub fn create_branch(&self, name: &str, start: Option<&str>, checkout: bool) -> IdeResult<()> {
        self.create_branch_with_overwrite(name, start, checkout, false)
    }

    /// Creates a branch or moves its tip when overwrite is explicitly enabled.
    pub fn create_branch_with_overwrite(
        &self,
        name: &str,
        start: Option<&str>,
        checkout: bool,
        overwrite: bool,
    ) -> IdeResult<()> {
        self.create_branch_recorded(name, start, checkout, overwrite, None).map(|_| ())
    }

    pub fn create_branch_recorded(
        &self,
        name: &str,
        start: Option<&str>,
        checkout: bool,
        overwrite: bool,
        expected_tip: Option<&str>,
    ) -> IdeResult<BranchCreation> {
        let options = checkout.then(CheckoutOptions::default);
        let outcome = self.create_branch_with(name, start, options.as_ref(), overwrite, expected_tip)?;
        outcome.created.ok_or_else(|| match outcome.checkout {
            CheckoutOutcome::CheckedOutInWorktree { branch, path } => IdeError::invalid(format!(
                "branch '{branch}' is already checked out in worktree at '{}'",
                path.display()
            )),
            _ => IdeError::invalid("Could not check out the new branch"),
        })
    }

    pub fn create_branch_with(
        &self,
        name: &str,
        start: Option<&str>,
        checkout: Option<&CheckoutOptions>,
        overwrite: bool,
        expected_tip: Option<&str>,
    ) -> IdeResult<BranchCreationOutcome> {
        let _scope = self.execution_scope();
        write::create_branch(self, name, start, checkout, overwrite, expected_tip)
    }

    pub fn undo_branch_creation(
        &self,
        name: &str,
        created: &BranchCreation,
        previous_head: Option<&HistoryTip>,
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::undo_branch_creation(self, name, created, previous_head)
    }

    /// Undoes a history rewrite: HEAD goes from `after` back to `before`, local changes kept.
    pub fn restore_head(&self, before: &str, after: &str) -> IdeResult<()> {
        self.restore_head_on_branch(before, after, None)
    }

    pub fn restore_head_on_branch(&self, before: &str, after: &str, branch: Option<&str>) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::restore_head(self, before, after, branch)
    }

    pub fn restore_rebase_checkout(
        &self,
        before: &str,
        after: &str,
        branch: &str,
        checkout: &HistoryTip,
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::restore_rebase_checkout(self, before, after, branch, checkout)
    }

    /// Deletes a local branch (`git branch -d`, `-D` when `force`).
    pub fn delete_branch(&self, branch: &str, force: bool) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::delete_branch(self, branch, force)
    }

    /// Deletes a local branch as IDEA does: without asking, force-deleting one that is not
    /// fully merged (reported as `unmerged`), and returning what [`Repo::restore_branch`]
    /// needs to undo it.
    pub fn delete_branch_restorable(&self, branch: &str) -> IdeResult<DeletedBranch> {
        let _scope = self.execution_scope();
        write::delete_branch_restorable(self, branch, None)
    }

    /// Deletes a local branch selected for cleanup with its remote branch.
    pub fn delete_tracking_branch(&self, branch: &str, tip: &str, upstream: &str) -> IdeResult<DeletedBranch> {
        let _scope = self.execution_scope();
        write::delete_branch_restorable(self, branch, Some((tip, upstream)))
    }

    /// Deletes a branch offered for cleanup after a merge, with a tip and HEAD ancestry check.
    pub fn delete_merged_branch(&self, branch: &str, expected_tip: &str) -> IdeResult<DeletedBranch> {
        let _scope = self.execution_scope();
        write::delete_merged_branch(self, branch, expected_tip)
    }

    /// Recreates a deleted branch at its old tip, with its upstream.
    pub fn restore_branch(&self, deleted: &DeletedBranch) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::restore_branch(self, deleted)
    }

    /// Renames a local branch (`git branch -m`); its upstream configuration moves with it,
    /// unless `unset_upstream` drops the tracking instead.
    pub fn rename_branch(&self, from: &str, to: &str, unset_upstream: bool) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::rename_branch(self, from, to, unset_upstream)
    }

    /// Merges `branch` into HEAD; local changes are stashed and restored around it. On
    /// conflicts an error is returned and the repository is left mid-merge
    /// (`branch_info().operation == Some("merge")`).
    pub fn merge(&self, branch: &str) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::merge(self, branch)
    }

    /// Rebases the current branch onto `onto`; local changes are stashed and restored.
    pub fn rebase(&self, onto: &str) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::rebase(self, onto)
    }

    pub fn rebase_branch(
        &self,
        plan: &BranchRebasePlan,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<HistoryTip> {
        let _scope = self.execution_scope();
        write::rebase_branch(self, plan, cancel, on_output)
    }

    /// Rebases the selected branch onto the original HEAD and leaves it checked out.
    pub fn checkout_rebase(
        &self,
        plan: &CheckoutRebasePlan,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<HistoryTip> {
        let _scope = self.execution_scope();
        write::checkout_rebase(self, plan, cancel, on_output)
    }

    /// Update Project › Reset to the Remote Branch: the current branch is moved to its
    /// freshly fetched tracked branch; local commits are dropped, local changes kept.
    pub fn reset_to_upstream(&self, cancel: &CancellationToken, on_output: &dyn Fn(String)) -> IdeResult<()> {
        self.reset_to_upstream_with_tags(FetchTagsMode::Auto, cancel, on_output)
    }

    pub fn reset_to_upstream_with_tags(
        &self,
        tags: FetchTagsMode,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::reset_to_upstream(self, tags, cancel, on_output)
    }

    /// Fast-forwards the requested branches to their upstreams, including branches
    /// checked out in a linked worktree. Fetches each remote once.
    pub fn update_branches(
        &self,
        branches: &[String],
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<Vec<BranchUpdate>> {
        self.update_branches_with_tags(branches, FetchTagsMode::Auto, cancel, on_output)
    }

    pub fn update_branches_with_tags(
        &self,
        branches: &[String],
        tags: FetchTagsMode,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<Vec<BranchUpdate>> {
        let _scope = self.execution_scope();
        write::update_branches(self, branches, tags, cancel, on_output)
    }

    /// Creates tag `name` on `commit` (annotated when `message` is given).
    pub fn create_tag(&self, name: &str, commit: &str, message: Option<&str>, force: bool) -> IdeResult<()> {
        let _scope = self.execution_scope();
        ops::create_tag(self, name, commit, message, force)
    }

    /// Deletes a local tag, returning what [`Repo::restore_tag`] needs to undo it.
    pub fn delete_tag(&self, name: &str) -> IdeResult<DeletedTag> {
        let _scope = self.execution_scope();
        ops::delete_tag(self, name)
    }

    /// Recreates a deleted tag (annotated ones with their message).
    pub fn restore_tag(&self, deleted: &DeletedTag) -> IdeResult<()> {
        let _scope = self.execution_scope();
        ops::restore_tag(self, deleted)
    }

    pub fn tags(&self) -> IdeResult<Vec<String>> {
        let _scope = self.execution_scope();
        let repo = self.gix()?;
        self.cached_tags(&repo)
    }
}
