//! Events streamed to the UI.

use crate::model::entry::AgentEntry;
use crate::model::session::{AgentLimit, AgentModelCatalog};
use crate::model::task::{AgentAttentionReason, AgentTask, is_false};
use ide_core::IpcPath;
use serde::{Deserialize, Serialize};
use specta::Type;

/// Streamed to the window that subscribed (`AgentManager::subscribe_as`).
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AgentEvent {
    Review {
        files: Vec<AgentReviewFile>,
        /// The queue is full: from here on files the agent changes are left out of it. Said once
        /// until the turns under way end.
        #[serde(default, skip_serializing_if = "is_false")]
        #[specta(optional)]
        left_out: bool,
    },
    /// A task was created or its metadata changed.
    Task {
        task: Box<AgentTask>,
    },
    Removed {
        id: String,
    },
    /// The task's conversation was cut to its first `length` entries (turns rolled back).
    Truncated {
        task: String,
        length: u32,
    },
    /// Entry `index` of `task` (of its subagent `subagent`) was added or replaced.
    Entry {
        task: String,
        subagent: Option<String>,
        index: u32,
        entry: AgentEntry,
    },
    /// Text was appended to entry `index` (an agent message or a thought): it read the first
    /// `from` UTF-16 units of its text when the previous event for it was sent.
    Append {
        task: String,
        subagent: Option<String>,
        index: u32,
        from: u32,
        text: String,
    },
    /// Text was appended to the output of tool entry `index`: it read the first `from` UTF-16
    /// units of its output when the previous event for it was sent. Any other change of the
    /// tool (status, title, diffs…) arrives as an `Entry`.
    ToolOutput {
        task: String,
        subagent: Option<String>,
        index: u32,
        from: u32,
        text: String,
    },
    /// An agent reported the usage limits of its account (shared by every task of `provider`).
    Limits {
        provider: String,
        limits: Vec<AgentLimit>,
    },
    /// A model lookup started or completed, including unsuccessful lookups.
    ModelCatalog {
        catalog: AgentModelCatalog,
    },
    /// The installed or configured agent providers changed.
    Providers,
    /// The task needs attention once (finished turn, explicit input, or failure).
    Attention {
        task: String,
        event_id: String,
        reason: AgentAttentionReason,
    },
    /// A rollback left these files alone: the user saved them in the IDE while the agent worked.
    SavesKept {
        task: String,
        files: Vec<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentReviewFile {
    pub path: IpcPath,
    pub revision: u32,
    pub hunks: u32,
    pub new_file: bool,
    /// A change still waits to learn who made it: the file cannot be decided on meanwhile.
    pub pending: bool,
    /// A new file no edit of the agent names: a command of the agent's likely made it, but
    /// someone else may have. Deleting it is confirmed apart.
    pub unconfirmed: bool,
}
