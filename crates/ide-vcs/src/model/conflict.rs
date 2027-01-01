//! Merge conflicts.

use serde::{Deserialize, Serialize};
use specta::Type;

/// Who stands on each side of the conflicts of the operation in progress (merge editor
/// titles, as IDEA labels them).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MergeSides {
    /// `merge`, `rebase`, `cherry-pick`, `revert`…; `None` outside an operation.
    pub operation: Option<String>,
    /// Git's "ours" is not the user's work: during a rebase stage 2 holds the commits
    /// rebased onto and stage 3 the user's commit being replayed. [`MergeVersions`] is
    /// already swapped; conflict markers in the file are not.
    pub reversed: bool,
    /// The current branch (for a rebase: the branch being rebased).
    pub branch: Option<String>,
    /// Short id of the commit being applied (REBASE_HEAD, CHERRY_PICK_HEAD, REVERT_HEAD)
    /// or merged (MERGE_HEAD).
    pub commit: Option<String>,
    /// The other branch: the one being merged, or the one rebased onto.
    pub other_branch: Option<String>,
}

/// Which version the user accepts, relative to the merge editor's labels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ConflictSide {
    Ours,
    Theirs,
}

/// What is in conflict at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ConflictKind {
    /// The file's content: the merge editor resolves it.
    Text,
    /// A versioned property (Subversion's `svn:ignore`…): pick a value.
    Property,
    /// The item itself: edited here and deleted there, added on both sides…
    Tree,
}

/// One conflict at a path, for the conflicts dialog: what a backend knows beyond the
/// three versions of [`MergeVersions`]. Git reports none (its conflicts are all text).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ConflictDetail {
    pub kind: ConflictKind,
    /// What happened, in the version control system's terms: `local file edit, incoming
    /// file delete upon update`.
    pub description: String,
    /// The property in conflict, with its local and incoming values (`None`: not set there).
    pub property: Option<String>,
    pub mine: Option<String>,
    pub theirs: Option<String>,
    /// A tree conflict whose incoming change deletes the item.
    pub incoming_delete: bool,
    /// The revisions holding the incoming change's two sides, for a diff of what came in.
    pub left: Option<String>,
    pub right: Option<String>,
}

/// The versions of a conflicted file as the merge editor shows them.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MergeVersions {
    /// Binary versions are available for whole-file acceptance, without decoding their data.
    #[serde(default)]
    pub binary: bool,
    pub base: Option<String>,
    /// The user's side ("Accept Yours"): git's stage 2, or stage 3 when `sides.reversed`.
    pub ours: Option<String>,
    pub theirs: Option<String>,
    pub sides: MergeSides,
    /// Three-way merge of the versions above: non-conflicting changes merged, each
    /// conflict left as a diff3 block (yours / base / theirs). `None` when a side is
    /// missing (deleted on one side).
    pub merged: Option<String>,
}
