//! Branches, tags and switching between them.

use crate::model::rebase::RebaseState;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchInfo {
    /// `None` when HEAD is detached.
    pub head: Option<String>,
    pub head_commit: Option<String>,
    pub upstream: Option<String>,
    /// The upstream as configured on the current branch, even before its tracking ref is fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_tracking: Option<UpstreamTracking>,
    #[serde(default)]
    #[specta(optional)]
    pub tracked_tip: Option<TrackedTip>,
    pub ahead: u32,
    pub behind: u32,
    /// Outgoing commits to the default Push destination, when it has a local tracking ref.
    #[serde(default)]
    #[specta(optional)]
    pub outgoing: Option<OutgoingCommits>,
    /// Merge / rebase / cherry-pick in progress.
    pub operation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebase: Option<RebaseState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UpstreamTracking {
    pub remote: String,
    pub branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TrackedTip {
    pub tracking: UpstreamTracking,
    pub commit: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct OutgoingCommits {
    pub remote: String,
    pub branch: String,
    /// Full local tracking ref, which may use a custom fetch refspec.
    pub reference: String,
    pub count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    pub name: String,
    pub remote: bool,
    pub current: bool,
    pub upstream: Option<String>,
    #[serde(default)]
    #[specta(optional)]
    pub tracked_tip: Option<TrackedTip>,
    pub ahead: u32,
    pub behind: u32,
    #[serde(default)]
    #[specta(optional)]
    pub outgoing: Option<OutgoingCommits>,
    pub last_commit_ms: f64,
    /// Tip commit id.
    #[serde(default)]
    pub commit: String,
}

/// What Update Selected did to one local branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum BranchUpdateStatus {
    Updated,
    UpToDate,
    /// Diverged from its upstream: left as it is.
    NotFastForward,
    NoUpstream,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchUpdate {
    pub branch: String,
    pub status: BranchUpdateStatus,
    /// Why it failed.
    pub message: Option<String>,
    /// Linked worktree where the update was attempted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<ide_core::IpcPath>,
}

/// How Checkout treats local changes that the switch would overwrite (IDEA's Smart
/// Checkout dialog).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CheckoutMode {
    /// Fail with [`CheckoutOutcome::LocalChanges`] and change nothing.
    #[default]
    Normal,
    /// Stash local changes, switch, and restore them (conflicts are left to resolve).
    Smart,
    /// Discard the local changes in the way (`git switch --discard-changes`).
    Force,
}

/// Checking out remote `origin/x` while local `x` has commits `origin/x` lacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DivergedLocal {
    /// Rebase local `x` onto `origin/x` (IDEA "Rebase onto Remote").
    Rebase,
    /// Reset local `x` to `origin/x` (IDEA "Drop Local Commits").
    Reset,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutOptions {
    #[serde(default)]
    pub mode: CheckoutMode,
    /// Required when checking out a remote branch whose local namesake is ahead of it.
    #[serde(default)]
    pub diverged: Option<DivergedLocal>,
    /// Check the branch out even though another worktree has it checked out.
    #[serde(default)]
    pub ignore_other_worktrees: bool,
}

/// Result of [`Repo::checkout_with`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CheckoutOutcome {
    Done,
    /// These local changes (repository-relative paths) would be overwritten.
    LocalChanges {
        files: Vec<String>,
    },
    /// These untracked files (repository-relative paths) would be overwritten by the
    /// checkout; with `removed`, they would be removed by it (tracked here, absent
    /// from the target).
    UntrackedFiles {
        files: Vec<String>,
        removed: bool,
    },
    /// Local branch `local` has commits that remote branch `remote` does not.
    LocalBranchAhead {
        local: String,
        remote: String,
    },
    /// Switched, but restoring the local changes (Smart Checkout) or the rebase stopped
    /// on conflicts in these files.
    Conflicts {
        files: Vec<String>,
    },
    /// Switched, but the saved changes could not be restored.
    RestoreFailed {
        message: String,
    },
    /// Git refused: `branch` is checked out in the linked worktree at `path`. Nothing
    /// changed; the branch can be worked on there.
    CheckedOutInWorktree {
        branch: String,
        path: PathBuf,
    },
}

impl CheckoutOutcome {
    pub(crate) fn switched(&self) -> bool {
        matches!(self, Self::Done | Self::Conflicts { .. } | Self::RestoreFailed { .. })
    }
}

/// HEAD before and after a history rewrite, for its Undo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HeadChange {
    pub before: String,
    pub after: String,
}

/// The branch tip before and after creation, used to roll back a partially successful operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BranchCreation {
    pub tip: String,
    pub previous_tip: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct BranchCreationOutcome {
    pub checkout: CheckoutOutcome,
    /// Present once the branch was created, even if restoring local changes needs attention.
    pub created: Option<BranchCreation>,
}

/// A deleted local branch, enough to restore it (IDEA's "Restore" notification action).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DeletedBranch {
    pub name: String,
    /// The commit the branch pointed at.
    pub tip: String,
    /// Its upstream (`origin/x`), restored with it.
    pub upstream: Option<String>,
    /// Configured remote and source branch, if the upstream is remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_upstream: Option<UpstreamTracking>,
    /// Tip that Git compared the deleted branch with when deciding it was unmerged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmerged_base: Option<String>,
    /// Git required a force delete because the branch was not fully merged.
    pub unmerged: bool,
}

/// A deleted tag, enough to restore it (Restore in the tag-deleted notification).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DeletedTag {
    pub name: String,
    /// What the tag pointed at: its tag object (annotated tags) or commit.
    pub target: String,
}
