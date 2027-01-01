//! Fetching, pulling and pushing.

use super::Repo;
use crate::commit::{ops, preserve};
use crate::model::branch::DeletedTag;
use crate::model::commit::{PushBranchOptions, PushOptions, PushTags};
use crate::remote::push_preview::{PushInspection, PushSelection};
use crate::remote::remotes;
use crate::{cli, repo, write};
use ide_core::error::PushReport;
use ide_core::workflow_settings::FetchTagsMode;
use ide_core::{CancellationToken, IdeError, IdeResult};

impl Repo {
    /// Deletes a branch on a remote (`git push <remote> --delete <branch>`); `branch` is the
    /// remote-tracking name, e.g. `origin/feature`.
    pub fn delete_remote_branch(
        &self,
        branch: &str,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::delete_remote_branch(self, branch, cancel, on_output)
    }

    /// Network operations stream progress lines through `on_output`.
    /// Fetches all remotes (pruning deleted branches).
    pub fn fetch(&self, cancel: &CancellationToken, on_output: &dyn Fn(String)) -> IdeResult<()> {
        self.fetch_with_tags(None, FetchTagsMode::Auto, cancel, on_output)
    }

    pub fn is_shallow(&self) -> IdeResult<bool> {
        self.gix()?.is_shallow().map_err(repo::gx)
    }

    /// Fetches the ancestors missing from a shallow checkout using Git's default fetch remote.
    pub fn unshallow(&self, cancel: &CancellationToken, on_output: &dyn Fn(String)) -> IdeResult<()> {
        self.unshallow_with_tags(FetchTagsMode::Auto, cancel, on_output)
    }

    pub fn unshallow_with_tags(
        &self,
        tags: FetchTagsMode,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        if !self.is_shallow()? {
            return Ok(());
        }
        let mut args = vec!["fetch", "--progress", "--unshallow"];
        args.extend(remotes::fetch_tag_args(tags, false));
        cli::run_streaming(&self.root, &args, cancel, on_output)?;
        if self.is_shallow()? {
            return Err(IdeError::invalid("The remote did not provide the full history"));
        }
        Ok(())
    }

    /// Update Project: pulls the upstream by merge or rebase. Local changes are stashed
    /// and restored; the merge mode fast-forwards when possible whatever `pull.ff` says.
    pub fn pull(&self, rebase: bool, cancel: &CancellationToken, on_output: &dyn Fn(String)) -> IdeResult<()> {
        self.pull_checked_branch(rebase, None, cancel, on_output)
    }

    pub fn pull_checked_branch(
        &self,
        rebase: bool,
        expected_branch: Option<&str>,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        self.pull_checked_branch_with_tags(rebase, expected_branch, FetchTagsMode::Auto, cancel, on_output)
    }

    pub fn pull_checked_branch_with_tags(
        &self,
        rebase: bool,
        expected_branch: Option<&str>,
        tags: FetchTagsMode,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        self.pull_with_options(rebase, expected_branch, tags, false, cancel, on_output)
    }

    pub fn pull_for_project_update(
        &self,
        rebase: bool,
        tags: FetchTagsMode,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        self.pull_with_options(rebase, None, tags, true, cancel, on_output)
    }

    fn pull_with_options(
        &self,
        rebase: bool,
        expected_branch: Option<&str>,
        tags: FetchTagsMode,
        update_project: bool,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        let tag_config = remotes::pull_tag_config(self, tags)?;
        let mut args: Vec<&str> = tag_config.iter().flat_map(|entry| ["-c", entry.as_str()]).collect();
        let mode: &[&str] = if rebase { &["--rebase"] } else { &["--no-rebase", "--ff"] };
        if update_project {
            args.extend(["-c", "submodule.recurse=false"]);
        }
        args.extend(["pull", "--progress"]);
        if update_project {
            args.push("--no-recurse-submodules");
        }
        args.extend_from_slice(mode);
        match tags {
            FetchTagsMode::Auto => {}
            FetchTagsMode::Sync => args.push("--prune"),
            FetchTagsMode::Always => args.push("--tags"),
            FetchTagsMode::Never => args.push("--no-tags"),
        }
        if let Some(branch) = expected_branch {
            write::require_checked_out_branch(self.root(), branch, cancel)?;
        }
        preserve::around(self, "Local changes saved before update", || {
            if let Some(branch) = expected_branch {
                write::require_checked_out_branch(self.root(), branch, cancel)?;
            }
            cli::run_streaming(&self.root, &args, cancel, on_output)
        })
    }

    /// Pushes the current branch. `set_upstream` pushes to the branch's remote (or
    /// `origin`) under the same name and records it as upstream.
    pub fn push(
        &self,
        force_with_lease: bool,
        set_upstream: bool,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        self.push_with(PushOptions { force_with_lease, set_upstream, ..Default::default() }, cancel, on_output)
            .map(drop)
    }

    /// [`Repo::push`] that also pushes tags (Push dialog › Push tags).
    pub fn push_with_tags(
        &self,
        force_with_lease: bool,
        set_upstream: bool,
        tags: Option<PushTags>,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        self.push_with(PushOptions { force_with_lease, set_upstream, tags, ..Default::default() }, cancel, on_output)
            .map(drop)
    }

    /// Pushes the current branch with the Push dialog's options.
    pub fn push_with(
        &self,
        options: PushOptions,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<PushReport> {
        let _scope = self.execution_scope();
        write::push(self, options, cancel, on_output)
    }

    /// Pushes the exact source and destination chosen in the Push dialog.
    pub fn push_selected(
        &self,
        selection: &PushSelection,
        inspected: Option<&PushInspection>,
        options: PushOptions,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<PushReport> {
        let _scope = self.execution_scope();
        write::push_selected(self, selection, inspected, options, cancel, on_output)
    }

    /// Repeats a rejected push with the exact lease reviewed in the dialog.
    pub fn force_push_rejected(
        &self,
        divergence: &ide_core::error::PushDivergence,
        tags: Option<PushTags>,
        no_verify: bool,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<PushReport> {
        let _scope = self.execution_scope();
        write::force_push_rejected(self, divergence, tags, no_verify, cancel, on_output)
    }

    /// Pushes a local branch, or its history up to `revision`, to its upstream (Git Log
    /// › Push…, Push All up to Here).
    pub fn push_branch(
        &self,
        branch: &str,
        revision: Option<&str>,
        force_with_lease: bool,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        write::push_branch(
            self,
            branch,
            PushBranchOptions { revision, force_with_lease, ..Default::default() },
            cancel,
            on_output,
        )
        .map(drop)
    }

    /// [`Repo::push_branch`] to remote branch `target` (None keeps the upstream's name)
    /// and/or remote `remote` (None keeps the upstream's remote). The Push dialog's
    /// editable target and remote picker.
    pub fn push_branch_to(
        &self,
        branch: &str,
        options: PushBranchOptions<'_>,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<PushReport> {
        let _scope = self.execution_scope();
        write::push_branch(self, branch, options, cancel, on_output)
    }

    /// Pushes one tag to `remote` (Push Tag › Push to …).
    pub fn push_tag(
        &self,
        tag: &str,
        remote: &str,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<PushReport> {
        let _scope = self.execution_scope();
        ops::push_tag(self, tag, remote, false, cancel, on_output)
    }

    /// Deletes a tag on `remote` (Delete on Remote, after deleting it locally).
    pub fn delete_remote_tag(
        &self,
        tag: &str,
        remote: &str,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        ops::push_tag(self, tag, remote, true, cancel, on_output).map(drop)
    }

    /// Deletes a locally removed tag on the configured remotes only at its original tip.
    pub fn delete_tag_on_remotes(
        &self,
        deleted: &DeletedTag,
        cancel: &CancellationToken,
        on_output: &dyn Fn(String),
    ) -> IdeResult<()> {
        let _scope = self.execution_scope();
        ops::delete_tag_on_remotes(self, deleted, cancel, on_output)
    }
}
