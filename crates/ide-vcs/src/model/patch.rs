//! Patches and shelves.

use crate::model::status::{ChangeKind, ChangedFile};
use serde::{Deserialize, Serialize};
use specta::Type;

/// A change list on the shelf.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ShelvedChangeList {
    /// Folder name under the shelf directory.
    pub id: String,
    pub name: String,
    pub time_ms: f64,
    /// Branch checked out when the changes were shelved.
    pub branch: Option<String>,
    /// Path base of the patch: the owning repository or a common directory for multiple repositories.
    #[serde(default)]
    pub repo: Option<ide_core::IpcPath>,
    /// Paths relative to the patch base.
    pub files: Vec<ChangedFile>,
}

/// One file of a patch (Apply Patch preview).
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PatchFile {
    /// Path relative to the repository root (after the change).
    pub path: String,
    pub old_path: Option<String>,
    pub kind: ChangeKind,
    pub added: u32,
    pub removed: u32,
    pub binary: bool,
    /// Applies cleanly to the working tree (otherwise a 3-way merge is attempted).
    pub applies: bool,
    #[serde(default)]
    pub missing_base: bool,
    /// The patch creates the file, but a file is already at its path.
    #[serde(default)]
    pub exists: bool,
}

#[derive(Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PatchFileDiff {
    pub path: ide_core::IpcPath,
    pub old_path: Option<ide_core::IpcPath>,
    pub content: PatchDiffContent,
}

#[derive(Debug, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PatchDiffContent {
    Text { before: Option<String>, after: Option<String> },
    Conflict { local: Option<String>, base: Option<String>, patched: Option<String> },
    Raw { local: Option<String>, patch: String, applies: bool },
    Binary,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ApplyOutcome {
    /// Repository-relative paths changed without conflicts.
    pub applied: Vec<String>,
    /// Repository-relative paths left with conflicts (index stages for the merge UI).
    pub conflicts: Vec<String>,
}
