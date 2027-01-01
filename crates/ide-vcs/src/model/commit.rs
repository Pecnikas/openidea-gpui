//! Commits, stashes and pushes the user asks for.

use crate::model::rebase::HistoryTip;
use crate::model::status::HunkRange;
use ide_core::IpcPath;
use serde::{Deserialize, Serialize};
use specta::Type;

/// Commit Options (IDEA's commit options popup).
#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitOptions {
    pub amend: bool,
    /// Amend this older commit instead of HEAD, with the history snapshot selected in the UI.
    #[serde(default)]
    pub amend_target: Option<AmendTarget>,
    pub sign_off: bool,
    /// `--author`, e.g. `Name <mail@example.com>`; `None` or blank uses the configured user.
    pub author: Option<String>,
    /// Explicit Git author date, e.g. an ISO 8601 timestamp with a time zone.
    #[serde(default)]
    pub author_date: Option<String>,
    /// False skips the pre-commit and commit-msg hooks (`--no-verify`).
    pub run_hooks: bool,
    /// Files committed with only some of their changes (IDEA's partial commit). They are
    /// committed through a temporary index, so neither the working tree nor the other
    /// entries of the index change; afterwards their index entries match the new commit.
    #[serde(default)]
    pub partial: Vec<PartialCommitFile>,
    /// Files committed with their working-tree content, staged or not.
    #[serde(default)]
    pub stage: Vec<ide_core::IpcPath>,
    /// Staged files left out of the commit; they stay staged afterwards.
    #[serde(default)]
    pub exclude: Vec<ide_core::IpcPath>,
}

/// What a successful commit has to say besides its id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", tag = "kind", content = "text")]
pub enum CommitNote {
    /// What its hooks printed.
    Hooks(String),
    /// Why the local changes put aside for the merge that it concludes are not back, or not as they were.
    ChangesNotBack(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AmendTarget {
    pub commit: String,
    pub head: HistoryTip,
    /// Remote-tracking branch names protected from history rewrites.
    #[serde(default)]
    pub protected_branches: Vec<String>,
}

/// A file of a partial commit: which of its changes against HEAD to commit.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PartialCommitFile {
    pub path: ide_core::IpcPath,
    /// The hunks to commit, as [`diff_hunks`] of the HEAD and on-disk texts reports them.
    pub hunks: Vec<HunkRange>,
    /// Hunks whose added and removed lines have individual inclusion.
    #[serde(default)]
    #[specta(optional)]
    pub line_hunks: Vec<PartialCommitHunk>,
    /// Before-commit edits against the exact text selected by these hunks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub prepared: Option<PreparedPartialCommit>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct PreparedPartialCommit {
    /// LF version of the selected text before running the language server.
    pub before: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PartialCommitHunk {
    pub range: HunkRange,
    /// The normalised texts that the user selected from, used to detect stale selections.
    pub old_text: String,
    pub new_text: String,
    /// Included deletions and additions, 0-based offsets within their respective sides.
    pub deletions: Vec<u32>,
    pub additions: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LargeCommitFile {
    pub path: ide_core::IpcPath,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Stash {
    pub index: u32,
    pub message: String,
    pub time_ms: f64,
    /// The stash commit; its changes are those against `base`.
    pub id: String,
    /// The commit the stash was made on (the stash commit's first parent).
    pub base: Option<String>,
    /// The stash's third parent, when untracked files were included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untracked: Option<String>,
}

impl Stash {
    pub(crate) fn same_entry(&self, other: &Self) -> bool {
        self.id == other.id && self.message == other.message && self.time_ms == other.time_ms
    }
}

/// Applying or popping a stash can leave the working tree with conflicts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum StashApplyOutcome {
    Done,
    Conflicts { repository: ide_core::IpcPath },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StashApplyResult {
    /// The entry's position when the operation started.
    pub index: u32,
    pub outcome: StashApplyOutcome,
}

/// Push dialog › Push tags: every tag, or only annotated tags on the pushed commits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum PushTags {
    All,
    CurrentBranch,
}

/// Options of [`Repo::push_branch_to`]: which commits to push and where to.
#[derive(Clone, Copy, Debug, Default)]
pub struct PushBranchOptions<'a> {
    /// Push only up to this commit of the branch (`None`: the whole branch).
    pub revision: Option<&'a str>,
    /// Remote branch name (`None` keeps the upstream's / the local name).
    pub target: Option<&'a str>,
    /// Remote to push to (`None` keeps the upstream's / the default remote).
    pub remote: Option<&'a str>,
    /// `git push --force-with-lease`.
    pub force_with_lease: bool,
    /// `git push --force` (Force push anyway after a rejected force-with-lease push).
    pub force: bool,
    /// Record the target as the branch's upstream even when it already has one.
    pub set_upstream: bool,
    /// Skip the pre-push hook (`--no-verify`).
    pub no_verify: bool,
}

/// Options of [`Repo::push_with`]: the Push dialog's choices for the current branch.
#[derive(Clone, Copy, Debug, Default)]
pub struct PushOptions {
    /// `git push --force-with-lease`.
    pub force_with_lease: bool,
    /// `git push --force` (Force push anyway after a rejected force-with-lease push).
    pub force: bool,
    /// Push to the branch's remote under the same name and record it as upstream.
    pub set_upstream: bool,
    /// Push tags too.
    pub tags: Option<PushTags>,
    /// Skip the pre-push hook (`--no-verify`).
    pub no_verify: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "kebab-case")]
pub enum CommitApplyKind {
    #[default]
    CherryPick,
    Revert,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitApplySource {
    #[serde(default)]
    pub kind: CommitApplyKind,
    pub repo: IpcPath,
    pub commit: String,
    pub base: String,
    pub author: Option<String>,
    pub author_date: Option<String>,
}
