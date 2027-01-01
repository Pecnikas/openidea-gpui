//! The entries of a conversation.

use crate::model::task::{AgentToolStatus, AgentTurnSummary, InterruptionReason};
use ide_core::IpcPath;
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentImage {
    pub mime_type: String,
    /// Base64, without a `data:` prefix.
    pub data: String,
    pub name: Option<String>,
    /// The `[Image #n]` label in the prompt text for an inline attachment.
    #[specta(optional)]
    pub inline_number: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolDiff {
    pub path: IpcPath,
    pub added: u32,
    pub removed: u32,
    #[serde(default)]
    #[specta(optional)]
    pub preview: Option<AgentDiffPreview>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentDiffPreview {
    /// Unified hunks from this call, independent of subsequent edits.
    pub patch: String,
    /// Fragment comparisons have no reliable file coordinates.
    pub numbered: bool,
    pub truncated: bool,
}

/// What a subagent is doing, as its parent reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentSubagentStatus {
    Running,
    /// One of its requests (a permission) waits for an answer.
    NeedsInput,
    Done,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPlanItem {
    pub content: String,
    /// `pending`, `in_progress` or `completed`.
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionOption {
    pub id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

/// A question the agent asks with `AskUserQuestion`, answered by picking options or typing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentQuestion {
    /// Stable answer identity when the provider supplies question ids.
    #[serde(default)]
    pub answer_key: Option<String>,
    #[serde(default)]
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub multi_select: bool,
    pub options: Vec<AgentQuestionOption>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentQuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub preview: Option<String>,
}

/// A form the agent asks the user to fill in (ACP `elicitation/create`, form mode).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentForm {
    pub fields: Vec<AgentFormField>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentFormField {
    /// The property name the answer is keyed by.
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    pub kind: AgentFormFieldKind,
    /// The choices of a `choice` or `choices` field.
    #[serde(default)]
    pub options: Vec<AgentFormOption>,
    /// The initial answer: option values, a text, a number, or `true` / `false`.
    #[serde(default)]
    pub default: Vec<String>,
    /// Bounds: the number of a `number` / `integer`, the length of a `text`, the count of `choices`.
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentFormFieldKind {
    Text,
    Number,
    Integer,
    Boolean,
    /// One of `options`.
    Choice,
    /// Any of `options`.
    Choices,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentFormOption {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// What an [`AgentEntry::Tool`] call that compacted the conversation reported.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentCompaction {
    /// Tokens in the context before and after, when the agent reported them.
    pub pre_tokens: Option<u32>,
    pub post_tokens: Option<u32>,
    /// It was cancelled or cut off (the call's status is `Failed`), rather than failing itself.
    pub stopped: bool,
}

/// How full a subagent's context window is, as its agent reports it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentSubagentContext {
    /// Tokens in its context window, as its latest request counted them.
    pub used: u32,
    /// Size of its model's context window, when known.
    #[serde(default)]
    #[specta(optional)]
    pub size: Option<u32>,
}

/// One item of a task's conversation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AgentEntry {
    User {
        text: String,
        /// Names of the files and images sent with it.
        attachments: Vec<String>,
        /// The images sent with it, shown in the conversation.
        #[serde(default)]
        images: Vec<AgentImage>,
        /// When it was sent (ms since the epoch); `None` in tasks saved before this was kept.
        #[serde(default)]
        sent_ms: Option<f64>,
        /// When the turn it started ended; `None` while it runs or when it was cut off.
        #[serde(default)]
        done_ms: Option<f64>,
        /// Sent into a running turn rather than starting one.
        #[serde(default)]
        steered: bool,
        /// Set when this turn was started automatically or via 1-click Resume to recover an interrupted turn.
        #[serde(default)]
        recovery: Option<InterruptionReason>,
        /// One-based automatic retry number for this continuation.
        #[serde(default)]
        retry_attempt: Option<u32>,
        /// What the turn this message started changed, recorded when it ended; `None` when it touched no files (and
        /// in tasks saved before this was kept).
        #[serde(default)]
        turn_summary: Option<AgentTurnSummary>,
    },
    Agent {
        text: String,
        /// When the agent started this message (ms since the epoch); `None` in tasks saved before or replayed history.
        #[serde(default)]
        sent_ms: Option<f64>,
    },
    /// A question that can be answered while the agent keeps working, or after the turn ends.
    Question {
        id: String,
        title: String,
        questions: Vec<AgentQuestion>,
        /// The submitted answers, or `Skipped`; `None` while unanswered.
        chosen: Option<String>,
    },
    Thought {
        text: String,
        /// When the reasoning started (ms since the epoch); `None` in tasks saved before.
        #[serde(default)]
        started_ms: Option<f64>,
    },
    Tool {
        id: String,
        title: String,
        /// ACP tool kind: `read`, `edit`, `execute`, `search`, `fetch`, `think`…
        kind: String,
        status: AgentToolStatus,
        locations: Vec<IpcPath>,
        /// Images returned by the tool, kept separately from its truncated text.
        #[serde(default)]
        images: Vec<AgentImage>,
        /// Text the tool reported (command output…), truncated.
        output: Option<String>,
        diffs: Vec<AgentToolDiff>,
        /// When the call started and ended (ms since the epoch); `None` in tasks saved before.
        #[serde(default)]
        started_ms: Option<f64>,
        #[serde(default)]
        ended_ms: Option<f64>,
        /// The command an `execute` call runs, from its structured input with a shell wrapper
        /// (`sh -c`, `pwsh -Command`) unwrapped; `None` when the agent gave none.
        #[serde(default)]
        command: Option<String>,
        /// Set on the call that stands for a compaction of the conversation.
        #[serde(default)]
        #[specta(optional)]
        compaction: Option<Box<AgentCompaction>>,
        /// The command line from the structured input before that unwrapping, for Copy Command
        /// and the tooltip; `None` when the agent gave no command or it was saved before this was kept.
        #[serde(default)]
        raw_command: Option<Box<String>>,
        /// The purpose the agent supplied for this command.
        #[serde(default)]
        description: Option<String>,
    },
    Plan {
        items: Vec<AgentPlanItem>,
        /// What the plan works toward, when the agent states it (Codex's plan explanation).
        #[serde(default)]
        explanation: Option<String>,
    },
    /// A subagent the agent started: its own session, whose entries are listed separately.
    Subagent {
        /// The subagent's session id.
        id: String,
        title: Option<String>,
        description: Option<String>,
        status: AgentSubagentStatus,
        error: Option<String>,
        /// What it was asked to do, last.
        prompt: Option<String>,
        /// Its answer.
        reply: Option<String>,
        /// Tool calls it made.
        tools: u32,
        /// Title of its latest tool call.
        activity: Option<String>,
        /// The model it runs on, as its agent reports it.
        #[serde(default)]
        #[specta(optional)]
        model: Option<String>,
        /// Its context use, as its agent reports it.
        #[serde(default)]
        #[specta(optional)]
        context: Option<AgentSubagentContext>,
        started_ms: f64,
        /// When it last stopped working; `None` while it works.
        ended_ms: Option<f64>,
        /// Whether it can be stopped on its own.
        cancellable: bool,
    },
    /// A message between sessions in a subagent's conversation: its task (`incoming`) or its report.
    Message { incoming: bool, text: String },
    Permission {
        id: u32,
        title: String,
        /// The shell command the request asks to run, from its structured input; `None` for
        /// any other request, whatever its title says.
        #[serde(default)]
        command: Option<String>,
        /// Why the user's own agent settings ask about this one, as their hook words it.
        #[serde(default)]
        reason: Option<String>,
        options: Vec<AgentPermissionOption>,
        /// Set when the request asks `AskUserQuestion`'s questions; answered with a JSON object
        /// of question to answer instead of an option.
        #[serde(default)]
        questions: Vec<AgentQuestion>,
        /// Set when the agent asks for a form (ACP elicitation); answered with a JSON object of
        /// field name to its values, `decline`, or nothing to cancel.
        #[serde(default)]
        form: Option<AgentForm>,
        /// Name of the chosen option, or `None` while pending. Cancelled requests read "Cancelled".
        chosen: Option<String>,
    },
    /// An informational notice from the agent (ACP `notice` update).
    Notice {
        title: String,
        description: String,
        /// `info`, `warning` or `error`.
        severity: String,
    },
    Error {
        message: String,
        /// A notice the agent reported (a config warning) rather than a failure.
        #[serde(default)]
        #[specta(optional)]
        warning: bool,
    },
}
