//! Tasks: their status, what starts one and what it changed.

use crate::model::entry::AgentImage;
use crate::model::memory::AgentMemoryOverrides;
use crate::model::session::{
    AgentBackgroundTask, AgentCommand, AgentConfigOption, AgentRetry, AgentTokens, AgentUsage,
};
use ide_core::IpcPath;
use ide_core::settings::AgentSkillMode;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

/// Why a task needs the user's attention (native / in-app notify).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentAttentionReason {
    Finished,
    Input,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentStatus {
    /// Creating the worktree / starting the agent.
    Starting,
    Running,
    /// Waiting for a permission answer.
    NeedsInput,
    /// The turn ended; the result can be reviewed or the conversation continued.
    Ready,
    Failed,
    /// The account's usage limit was reached; the conversation can go on once it resets.
    Limited,
    Archived,
}

/// What a task's agent can do beyond a plain conversation, as it reported when its
/// session started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentCapabilities {
    /// Images in messages.
    pub images: bool,
    /// The conversation can be copied into a new task (`session/fork`).
    pub fork: bool,
    /// Its latest turns can be dropped.
    pub rollback: bool,
    /// A message can join the running turn instead of waiting for it.
    pub steer: bool,
    /// It reports its background tasks and stops them one by one.
    pub background_tasks: bool,
    /// The connected agent can report a breakdown of its context window.
    pub context_usage: bool,
    /// Audio in messages (`promptCapabilities.audio`).
    #[serde(default, skip_serializing_if = "is_false")]
    #[specta(optional)]
    pub audio: bool,
    /// Native document attachments (e.g. PDF document blocks or document blobs).
    #[serde(default, skip_serializing_if = "is_false")]
    #[specta(optional)]
    pub documents: bool,
}

/// Why `AgentManager` is shutting down its live tasks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentShutdownReason {
    WindowClose,
    #[default]
    Quit,
    Restart,
    BackendUpgrade,
    BackendStop,
}

/// Why an in-flight turn stopped before completing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum InterruptionReason {
    WindowClose,
    Quit,
    Restart,
    BackendUpgrade,
    BackendStop,
    UnexpectedExit,
    NetworkTimeout,
    CursorCapacity,
}

impl From<AgentShutdownReason> for InterruptionReason {
    fn from(reason: AgentShutdownReason) -> Self {
        match reason {
            AgentShutdownReason::WindowClose => Self::WindowClose,
            AgentShutdownReason::Quit => Self::Quit,
            AgentShutdownReason::Restart => Self::Restart,
            AgentShutdownReason::BackendUpgrade => Self::BackendUpgrade,
            AgentShutdownReason::BackendStop => Self::BackendStop,
        }
    }
}

/// Recovery metadata recorded when an active turn was interrupted before finishing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentInterrupted {
    pub reason: InterruptionReason,
    pub at_ms: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub was_waiting_for_input: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_mode: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_resume_once: bool,
}

/// Summary returned when reconciling interrupted tasks for a connected project window.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentRecoveryReport {
    /// Unique identifier of this `AgentManager` process incarnation.
    pub instance_id: String,
    /// `true` on the first reconciliation of this `AgentManager` incarnation.
    pub first_reconcile: bool,
    /// Task IDs automatically resumed during this reconciliation.
    pub auto_resumed: Vec<String>,
    /// Task IDs remaining in `Interrupted` (`Ask to resume`).
    pub interrupted: Vec<String>,
}

pub(super) fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Isolation {
    /// A new git worktree on its own branch.
    Worktree,
    /// The project's own checkout.
    #[default]
    Local,
}

/// File copies removed by checkpoint retention. Turn indices are zero-based.
#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExpiredCheckpoints {
    pub baseline: bool,
    /// The number of expired turns at the start of the conversation.
    pub turns: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentTask {
    /// Original project folder; absent in tasks saved before per-task roots.
    #[serde(default)]
    pub project_root: Option<IpcPath>,
    pub id: String,
    pub title: String,
    /// [`AgentProvider::id`].
    pub provider: String,
    /// Model the task runs on (its `model` setting), when known.
    pub model: Option<String>,
    pub status: AgentStatus,
    /// The task's own turn has ended; only its subagents work or wait for input.
    #[serde(default, skip_serializing_if = "is_false")]
    #[specta(optional)]
    pub turn_ended: bool,
    /// This task was imported from an external session.
    #[serde(default)]
    #[specta(optional)]
    pub imported: bool,
    /// Next prompts the agent suggests (`prompt_suggestions_update`); gone once a turn starts, never saved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompt_suggestions: Box<Vec<String>>,
    pub isolation: Isolation,
    /// Directory the agent works in (the worktree, or the project root).
    pub cwd: IpcPath,
    /// Branch of the task's worktree.
    pub branch: Option<String>,
    /// Branch (or revision) the worktree was created from.
    pub base: Option<String>,
    /// Commit the task's changes are compared against (worktree tasks; local ones use `HEAD`).
    pub base_commit: Option<String>,
    /// Worktree attempts created together share this id, including after restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<String>,
    /// Why the task failed, when it did.
    pub error: Option<String>,
    pub created_ms: f64,
    pub updated_ms: f64,
    /// Which file rollback points were removed by checkpoint retention.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub expired_checkpoints: Option<Box<ExpiredCheckpoints>>,
    /// The session's settings (model, mode, thinking effort…) as last reported, with the
    /// user's choices applied.
    pub config: Vec<AgentConfigOption>,
    /// Slash commands the agent offers.
    pub commands: Vec<AgentCommand>,
    /// Context window use, when the agent reports it.
    pub usage: Option<AgentUsage>,
    /// Messages waiting for the current turn to end, oldest first.
    pub queue: Vec<AgentQueued>,
    /// Messages sent into the running turn that the agent has not taken yet, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[specta(optional)]
    pub steering: Vec<AgentQueued>,
    #[serde(default)]
    pub capabilities: AgentCapabilities,
    /// When a [`AgentStatus::Limited`] task's limit resets (ms since the epoch), if the agent said.
    #[serde(default)]
    pub resets_ms: Option<f64>,
    /// The agent is retrying a failed API request (connection lost, overloaded…); cleared
    /// by its next output or any status change.
    #[serde(default)]
    pub retry: Option<AgentRetry>,
    /// What the agent runs in the background (shells, subagents, monitors), oldest first.
    // Boxed so that `AgentEvent::Task` stays within clippy's `large_enum_variant` bound on Windows.
    #[serde(default)]
    pub background: Box<Vec<AgentBackgroundTask>>,
    /// Per-session MCP server enable/disable overrides (`server_name` -> `enabled`), including `"openidea"`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_overrides: BTreeMap<String, bool>,
    /// Per-session skill modes (`skill name` -> mode), on top of the settings' policies.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skill_overrides: BTreeMap<String, AgentSkillMode>,
    /// Per-session memory overrides (auto-memory mode and per-entry modes), boxed to keep `AgentEvent::Task` small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub memory_overrides: Option<Box<AgentMemoryOverrides>>,
    /// Token counts of the last turn and context compressions, when the agent reports them.
    // Boxed so that `AgentEvent::Task` stays within clippy's `large_enum_variant` bound on Windows.
    #[serde(default)]
    pub stats: Box<AgentSessionStats>,
    /// Set when the task's last active turn was interrupted (window close, restart, crash, or
    /// expired network retry window) and has not been resumed or dismissed yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<Box<AgentInterrupted>>,
    /// Persisted unseen reply / input / failure state across window closes and remote reattaches.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unread: bool,
    /// Per-session recovery / network auto-retry window override in minutes (`0` = Off; `None` = inherit global).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_window_mins: Option<u32>,
    /// Provenance metadata when this task was created or continued by an [`crate::automation::AgentAutomation`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub automation: Option<Box<crate::automation::AgentTaskAutomation>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionStats {
    /// The last turn's tokens (`session/prompt` result `usage`).
    #[serde(default)]
    pub tokens: Option<AgentTokens>,
    /// How many times the agent compressed the conversation (Hermes `compressionDepth`).
    #[serde(default)]
    pub compressions: u32,
}

impl AgentImage {
    /// The type the bytes are in. Agents reject an image whose declared type doesn't match its
    /// bytes, and a pasted image's declared type can be wrong (a browser's JPEG or WebP copied as
    /// `image/png`). Falls back to `mime_type` for formats not recognised here.
    pub fn media_type(&self) -> &str {
        let head = crate::acp::normalize_base64(&self.data[..self.data.len().min(16)]);
        match head.as_slice() {
            [0x89, b'P', b'N', b'G', ..] => "image/png",
            [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
            [b'G', b'I', b'F', b'8', ..] => "image/gif",
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
            _ => &self.mime_type,
        }
    }
}

/// A message to the agent: text, plus files to look at and images.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPrompt {
    pub text: String,
    pub files: Vec<IpcPath>,
    pub images: Vec<AgentImage>,
    /// The file open in the editor when the message was sent. Only a hint of where the user
    /// is looking; unlike `files`, its text is never embedded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub editor: Option<EditorContext>,
}

/// The editor state the user's message was sent from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EditorContext {
    pub path: IpcPath,
    /// The file's tab was shown; `false` while another tab (this chat) was.
    pub visible: bool,
    /// The editor holds changes that are not saved to the file.
    pub dirty: bool,
}

/// Provenance carried with a scheduled turn (`SameTask`, `Send Later`, or `/loop`), including
/// while queued behind a busy turn, so trust and approval ceilings are re-checked at dispatch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTurnMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<crate::automation::AutomationPermissionMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_choices: Vec<AgentConfigChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_schedule_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentQueued {
    pub id: String,
    pub prompt: AgentPrompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(skip)]
    pub scheduled: Option<ScheduledTurnMeta>,
}

/// A setting chosen for a new task, by [`AgentConfigOption::id`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfigChoice {
    pub id: String,
    pub value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NewAgentTask {
    /// Validated by the host; defaults to the window project root.
    #[serde(default)]
    pub project_root: Option<IpcPath>,
    pub prompt: AgentPrompt,
    pub provider: String,
    /// Settings for the new session (model, mode…).
    pub config: Vec<AgentConfigChoice>,
    pub isolation: Isolation,
    /// Branch to start the worktree from; the current branch when `None`.
    pub base: Option<String>,
    /// Per-session MCP server enable/disable overrides (`server_name` -> `enabled`).
    #[serde(default)]
    pub mcp_overrides: BTreeMap<String, bool>,
    /// Per-session skill modes (`skill name` -> mode).
    #[serde(default)]
    pub skill_overrides: BTreeMap<String, AgentSkillMode>,
    /// Per-session memory overrides (auto-memory mode and per-entry modes).
    #[serde(default)]
    #[specta(optional)]
    pub memory_overrides: Option<AgentMemoryOverrides>,
    /// Creates the task without sending `prompt` (it only names the task): the composer's
    /// `!` command runs in it first.
    #[serde(default)]
    pub idle: bool,
    /// A throwaway task (Generate Commit Message): it isn't saved, so it doesn't outlive a
    /// restart, and the agent keeps no session history of its own for it.
    #[serde(default)]
    pub ephemeral: bool,
}

/// A file the task changed: against [`AgentTask::base_commit`], or against `HEAD` in the
/// grouped view. A file already changed as the task started is compared with how it was then.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentChange {
    pub path: IpcPath,
    pub rel_path: String,
    pub kind: ide_vcs::ChangeKind,
    pub added: u32,
    pub removed: u32,
    /// Path before a rename; the left side of its diff reads this path.
    pub old_path: Option<String>,
    /// The repository the file is in, when the task's project holds nested repositories.
    pub repo: Option<IpcPath>,
}

/// A commit made while the task ran, with the files it changed against its first parent.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommit {
    pub id: String,
    pub short_id: String,
    pub summary: String,
    pub message: String,
    pub time_ms: f64,
    /// First parent, or `None` for a root commit.
    pub parent: Option<String>,
    pub files: Vec<AgentChange>,
}

/// What one turn changed: how many files, and the lines it added and removed among them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurnSummary {
    pub files: u32,
    pub added: u32,
    pub removed: u32,
}

impl AgentTurnSummary {
    /// The sums of `changes`; `None` when there are none.
    pub(crate) fn of(changes: &[AgentChange]) -> Option<Self> {
        (!changes.is_empty()).then(|| Self {
            files: changes.len() as u32,
            added: changes.iter().map(|c| c.added).sum(),
            removed: changes.iter().map(|c| c.removed).sum(),
        })
    }
}

/// Which comparison a rollback of the task's changes uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentChangesView {
    /// Everything since the task started: against the commit then, or the user's uncommitted
    /// version of the file.
    #[default]
    SinceStart,
    /// The uncommitted files against `HEAD`; commits made since the start stay.
    Group,
    /// What the last turn changed, against the checkout as that turn started.
    LastTurn,
}

/// A task's uncommitted files and the commits made since it started.
#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentChanges {
    /// Files changed against `HEAD`, less those changed before the task started and untouched since.
    pub uncommitted: Vec<AgentChange>,
    /// Commits from the task's start (exclusive) to `HEAD` (inclusive), newest first. Empty
    /// for tasks working in the project's own checkout.
    pub commits: Vec<AgentCommit>,
}

/// What accepting a worktree task's changes copied into the local checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentAcceptOutcome {
    /// Relative paths copied into the checkout (uncommitted), including ones already identical.
    pub accepted: Vec<String>,
    /// Files left alone because the checkout has its own edits to them.
    pub skipped: Vec<AgentAcceptSkipped>,
}

/// A file accept left alone, with why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentAcceptSkipped {
    pub path: String,
    pub reason: String,
}
