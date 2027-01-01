//! Change lists.

use crate::commit::commit_message::CommitApplySource;
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Changelist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub comment: String,
    #[serde(default)]
    pub applied_commit: Option<CommitApplySource>,
}

/// A changelist a version control system keeps itself (`svn changelist`, a Perforce
/// pending change), with its files. Id [`changelists::DEFAULT_ID`] is the default list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BackendChangelist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub comment: String,
    pub files: Vec<ide_core::IpcPath>,
}

/// User change lists of a project and which list each changed file belongs to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChangelistState {
    pub lists: Vec<Changelist>,
    /// Id of the active list (receives new changes).
    pub active: String,
    /// Project-relative path → list id. Files not listed belong to the active list.
    #[serde(default)]
    pub files: std::collections::BTreeMap<String, String>,
}
