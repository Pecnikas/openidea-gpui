//! Git integration. Reads (status, diff, blame, log) use gitoxide in-process;
//! writes (commit, checkout, push/pull, stash, merge) shell out to `git` so
//! hooks, credentials and signing behave exactly as on the command line.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

mod api;
mod backend;
mod changelist;
mod cli;
mod commit;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzz;
mod log;
mod model;
mod remote;
mod repo;
pub mod settings_repo;
mod worktree;
mod write;

pub use api::{Repo, committer_identity_known, diff_hunks, init, is_full_commit_id, is_valid_reference_name};
pub use backend::{Backend, BackendProvider, ExternalUpdate, UpdateSummary, UpdatedItem};
pub use changelist::patch::mapping::candidates::{
    PatchDirectoryMatches, PatchDirectoryScope, discover_patch_directories,
};
pub use changelist::patch::mapping::{MappedPatch, PatchPathMapping, PatchPlacement};
pub use changelist::patch::{ProjectPatch, rebase_patch};
pub use changelist::{changelists, shelf};
pub use cli::execution::with_git_executable;
pub use cli::index_writes::is_own_index_write;
pub use cli::{
    GitCommandObserver, askpass_env, detected_git_executable, filter_overrides_from, git_version, restrict,
    set_askpass_env, set_default_git_executable, set_git_command_observer,
};
#[cfg(target_os = "linux")]
pub use cli::{git_http_transport, git_lfs_program};
pub use commit::commit_message::{
    ApplyCommitOptions, ApplyCommitReview, CommitMessageWatch, CommitMessages, PendingCommitApply,
};
pub use commit::manage::{MergeOptions, MergeOutcome, RebaseOptions, RemoteEdit, Worktree};
pub use commit::ops::UNSTAGED_CHANGES_PREVENT_REBASE;
pub use commit::rebase_editor::{
    RebaseEdit, RebaseEditKind, RebaseEditorOperation, RebaseEditorReply, RebaseFixupMessage, RebaseTodoRow,
};
pub use commit::signing::{GitSigningConfig, GitSigningEdit, GpgSigningKey, SshSigningKey};
pub use ide_core::error::{PushRefResult, PushRefStatus, PushReport};
pub use log::cherry_pick_plan::CherryPickOptions;
pub use log::compare::{CompareResult, CompareScope, RepositoryComparison, WorkingTreeChange};
pub use model::branch::{
    Branch, BranchCreation, BranchCreationOutcome, BranchInfo, BranchUpdate, BranchUpdateStatus, CheckoutMode,
    CheckoutOptions, CheckoutOutcome, DeletedBranch, DeletedTag, DivergedLocal, HeadChange, OutgoingCommits,
    TrackedTip, UpstreamTracking,
};
pub use model::changelist::{BackendChangelist, Changelist, ChangelistState};
pub use model::commit::{
    AmendTarget, CommitNote, CommitOptions, LargeCommitFile, PartialCommitFile, PartialCommitHunk,
    PreparedPartialCommit, PushBranchOptions, PushOptions, PushTags, Stash, StashApplyOutcome, StashApplyResult,
};
pub use model::commit::{CommitApplyKind, CommitApplySource};
pub use model::conflict::{ConflictDetail, ConflictKind, ConflictSide, MergeSides, MergeVersions};
pub use model::history::{
    BlameLine, BlockHistory, BlockHistoryAnchor, BlockHistorySummary, BlockRevision, BlockRevisionSpot,
    BlockRevisionSummary, BlockSpotRange, Commit, LogDetails, LogOrder, LogQuery,
};
pub use model::patch::{ApplyOutcome, PatchDiffContent, PatchFile, PatchFileDiff, ShelvedChangeList};
pub use model::rebase::{
    BranchRebasePlan, CheckoutRebasePlan, CheckoutRebaseRemote, HistoryTip, RebaseAction, RebaseEntry, RebaseState,
    ResetMode, RewrittenCommit,
};
pub use model::status::{
    ChangeKind, ChangedFile, FileLineStats, FileStatus, HunkKind, HunkRange, LineHunk, LinkTarget, RevisionChange,
    StagingPatchEntry, StagingPatchSide, VcsKind,
};
pub use remote::clone::{CloneOptions, clone, clone_with, clone_with_env};
pub use remote::github_credential::{
    git_config_env, github_credential_config, github_unavailable_config, is_github_login,
};
pub use remote::incoming::IncomingRefsReport;
pub use remote::push_preview::{
    CommitPushTarget, DefaultPushTarget, PushInspection, PushSelection, PushTargetChoices, PushTargetState,
};
pub use remote::remotes::{FetchReport, Remote};
pub use repo::DiffEntry;
pub use repo::roots::{ProjectUpdateTarget, Repos, marked_folders};
pub use worktree::checked_out::{Checkout, CheckoutRecord};
pub use worktree::diff::build_partial_patch;
pub use worktree::external_diff::{ExternalDiffSide, launch_external_diff};
pub use worktree::ignore::{IgnoreDestination, add_to_ignore};
pub use worktree::lfs::LfsStatus;
pub use worktree::metadata_watch::MetadataWatch;
pub use worktree::staged_text::{StagedText, StagedTextEdit, StagingLineHunk, StagingLineHunks};
pub use worktree::submodules::SubmoduleRollbackSource;
pub use worktree::text_encoding::TextEncoding;
pub use write::PendingChange;
