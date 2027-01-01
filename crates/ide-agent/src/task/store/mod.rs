//! The file a task is saved in, and reading it back.

pub(crate) mod checkpoint_retention;
pub(crate) mod save;

use super::{Task, config, now_ms};
use crate::conversation::{Conversation, SavedSubagent};
use crate::manager::fork::ForkStart;
use crate::manager::shared::Shared;
use crate::model::{AgentConfigChoice, AgentContextUsage, AgentEntry, AgentTask};
use crate::providers::provider;
use crate::task::session::recorded::RecordedLoad;
use crate::task::state::{AutonomousTurn, PendingModel, TaskState, is_false, is_zero};
use crate::task::stream::Streamed;
use crate::task::turn::checkout::turn_starts;
use crate::worktree;
use parking_lot::Mutex;
use save::{SavedFile, overlay_subagent_sidecar};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskFile {
    pub(crate) task: AgentTask,
    pub(crate) session_id: Option<String>,
    pub(crate) entries: Vec<AgentEntry>,
    /// Settings the user chose, re-applied to every new or reloaded session.
    #[serde(default)]
    pub(crate) wanted: Vec<AgentConfigChoice>,
    /// Pending model option id in task files saved before pending settings were stored separately.
    #[serde(default, skip_serializing)]
    pub(crate) pending_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending_switch: Option<PendingModel>,
    /// In the project's own checkout: files already changed when the task started.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) before: BTreeMap<String, worktree::Stamp>,
    /// The folder (in the task store) with copies of the `before` files, for rolling back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) saved: Option<String>,
    /// In the project's own checkout, where the user and other tasks change files too: the
    /// files that changed while one of this task's turns ran, the only ones its changes list.
    /// `None` for a worktree task, and a task saved before these were recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) touched: Option<BTreeSet<String>>,
    /// The turn (from one) of the last save the IDE made for the user on each path. A rollback across that save
    /// leaves the file alone unless it is the only one chosen.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) ide_saves: BTreeMap<String, usize>,
    /// The checkout as the last turn started, in task files saved before every turn's was kept.
    #[serde(default, skip_serializing)]
    pub(crate) turn: Option<worktree::TurnStart>,
    /// The checkout as each turn of the conversation started (by turn, `None` where it wasn't
    /// recorded), the copies in the store's `<id>.turn` folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "worktree::saved_turns")]
    pub(crate) turns: Vec<Option<worktree::TurnStart>>,
    /// Zero-based turn indices whose prompt never reached `session/prompt` (cancelled or failed
    /// before dispatch), so they changed no files and never entered the agent's history.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) unsent_turns: BTreeSet<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) subagents: Vec<SavedSubagent>,
    /// Turns to drop from the session once it is loaded (a fork of an earlier point).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) pending_rollback: u32,
    /// The user named the task: its agent's own title updates no longer replace it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) title_renamed: bool,
    /// Title showing before the user named the task, so a blank rename can restore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) auto_title: Option<String>,
    /// [`NewAgentTask::ephemeral`]: the task file is never written, and new sessions ask the
    /// agent not to save their history.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) ephemeral: bool,
    /// Start the first session as a fork of a recorded native one (once).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending_native_fork: Option<ForkStart>,
    /// Last context-window breakdown reported by the agent, served when the session is idle or
    /// offline after idle release / restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) context_usage: Option<AgentContextUsage>,
}

/// A task file with its history left unread: what is decoded for every task at startup.
#[derive(Deserialize)]
struct SavedHead {
    entries: Counted,
    #[serde(default, rename = "subagents")]
    _subagents: serde::de::IgnoredAny,
    #[serde(default, rename = "turn")]
    _turn: serde::de::IgnoredAny,
    #[serde(default, rename = "turns")]
    _turns: serde::de::IgnoredAny,
    #[serde(default, rename = "unsentTurns")]
    _unsent_turns: serde::de::IgnoredAny,
    #[serde(flatten)]
    rest: serde_json::Map<String, Value>,
}

/// The history in a task file, the rest left unread.
#[derive(Deserialize)]
struct SavedBody {
    entries: Vec<Value>,
    #[serde(default)]
    subagents: Vec<SavedSubagent>,
    #[serde(default)]
    turn: Option<worktree::TurnStart>,
    #[serde(default, with = "worktree::saved_turns")]
    turns: Vec<Option<worktree::TurnStart>>,
    #[serde(default, rename = "unsentTurns")]
    unsent_turns: BTreeSet<u32>,
}

/// The length of a JSON array, its items skipped.
struct Counted(usize);

impl<'de> Deserialize<'de> for Counted {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Counted;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an array")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Counted, A::Error> {
                let mut n = 0;
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    n += 1;
                }
                Ok(Counted(n))
            }
        }
        deserializer.deserialize_seq(Visitor)
    }
}

/// A task file without its history (empty in the result), and how many entries its
/// conversation has.
pub(crate) fn read_head(bytes: &[u8]) -> Result<(TaskFile, usize), String> {
    let head: SavedHead = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let mut rest = head.rest;
    let legacy = rest.get("task").and_then(|task| task.get("imported")).is_none();
    rest.insert("entries".into(), json!([]));
    let mut file = serde_json::from_value::<TaskFile>(upgrade(Value::Object(rest))).map_err(|e| e.to_string())?;
    if legacy && file.task.imported {
        // Only possible legacy imports need a second pass. Skip message bodies and snapshots.
        #[derive(Deserialize)]
        struct EntryHead<'a> {
            #[serde(rename = "type")]
            kind: &'a str,
            #[serde(rename = "sentMs")]
            sent: Option<f64>,
        }
        #[derive(Deserialize)]
        struct LocalHistory<'a> {
            #[serde(borrow)]
            entries: Vec<EntryHead<'a>>,
            turns: Option<Counted>,
            turn: Option<serde::de::IgnoredAny>,
        }
        file.task.imported = serde_json::from_slice::<LocalHistory>(bytes).is_ok_and(|h| {
            h.turn.is_none()
                && h.turns.is_none_or(|turns| turns.0 == 0)
                && !h.entries.iter().any(|e| e.kind == "user" && e.sent.is_some())
        });
    }
    Ok((file, head.entries.0))
}

/// The history saved in the task file at `path`.
fn read_body(path: &Path) -> Result<History, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let body: SavedBody = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    drop(bytes);
    let entries = body
        .entries
        .into_iter()
        .map(|mut entry| {
            upgrade_entry(&mut entry);
            serde_json::from_value::<AgentEntry>(entry)
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(History::new(entries, body.subagents, body.turn, body.turns, body.unsent_turns))
}

/// A task's conversation and the checkout as each of its turns started.
#[derive(Default)]
pub(crate) struct History {
    pub(crate) conversation: Conversation,
    /// See `TaskFile::turns`.
    pub(crate) turns: Vec<Option<Arc<worktree::TurnStart>>>,
    /// See `TaskFile::unsent_turns`.
    pub(crate) unsent_turns: BTreeSet<u32>,
    /// The task file's conversation couldn't be read: the task shows an empty one, and saving
    /// it is refused so the file keeps what it has.
    pub(super) unreadable: bool,
}

impl History {
    fn new(
        entries: Vec<AgentEntry>,
        subagents: Vec<SavedSubagent>,
        turn: Option<worktree::TurnStart>,
        turns: Vec<Option<worktree::TurnStart>>,
        unsent_turns: BTreeSet<u32>,
    ) -> Self {
        let conversation = Conversation::restore(entries, subagents);
        let mut turns: Vec<_> = turns.into_iter().map(|t| t.map(Arc::new)).collect();
        // Saved with the last turn's only: the turns before it have none.
        if turns.is_empty()
            && let Some(last) = turn
        {
            turns.resize(turn_starts(&conversation.main.entries).len().saturating_sub(1), None);
            turns.push(Some(Arc::new(last)));
        }
        Self { conversation, turns, unsent_turns, unreadable: false }
    }

    /// The history saved in the task file at `path`, settled: the agent that was running
    /// when it was saved did not survive the restart.
    pub(crate) fn read(path: &Path) -> Self {
        match read_body(path) {
            Ok(mut history) => {
                overlay_subagent_sidecar(&mut history, path);
                history.conversation.settle(now_ms());
                history
            }
            Err(e) => {
                tracing::warn!("reading the conversation of agent task {}: {e}", path.display());
                Self { unreadable: true, ..Self::default() }
            }
        }
    }
}

/// How many times a save cloned the whole task, in test builds.
#[cfg(test)]
pub(crate) static TASK_FILE_COPIES: std::sync::LazyLock<Mutex<HashMap<String, u32>>> =
    std::sync::LazyLock::new(Mutex::default);

/// A task's [`History`], read from its file the first time anything needs it: most tasks of
/// a project aren't opened between two starts, and their conversations are most of what the
/// task store holds.
pub(crate) struct StoredHistory {
    /// The task file, for a history not read yet.
    file: Option<PathBuf>,
    history: std::cell::OnceCell<History>,
}

impl StoredHistory {
    fn loaded(history: History) -> Self {
        Self { file: None, history: std::cell::OnceCell::from(history) }
    }

    fn on_disk(file: PathBuf) -> Self {
        Self { file: Some(file), history: std::cell::OnceCell::new() }
    }

    /// Whether the history is already loaded in memory.
    pub(crate) fn is_loaded(&self) -> bool {
        self.history.get().is_some()
    }
}

impl std::ops::Deref for StoredHistory {
    type Target = History;

    fn deref(&self) -> &History {
        self.history.get_or_init(|| self.file.as_deref().map(History::read).unwrap_or_default())
    }
}

impl std::ops::DerefMut for StoredHistory {
    fn deref_mut(&mut self) -> &mut History {
        let _ = &**self;
        self.history.get_mut().expect("the history was just read")
    }
}

impl Task {
    /// A task whose conversation is at hand (a new task, a copy).
    pub(crate) fn restore(mut file: TaskFile, shared: Arc<Shared>) -> Arc<Self> {
        let adopt = file.entries.is_empty() && file.session_id.is_some();
        let history = History::new(
            std::mem::take(&mut file.entries),
            std::mem::take(&mut file.subagents),
            file.turn.take(),
            std::mem::take(&mut file.turns),
            std::mem::take(&mut file.unsent_turns),
        );
        Self::assemble(file, StoredHistory::loaded(history), adopt, shared)
    }

    /// A task read from the store without its conversation (`head`, see [`read_head`]): the
    /// conversation is read from `path` once something needs it.
    pub(crate) fn restore_saved(head: TaskFile, entries: usize, path: PathBuf, shared: Arc<Shared>) -> Arc<Self> {
        let adopt = entries == 0 && head.session_id.is_some();
        Self::assemble(head, StoredHistory::on_disk(path), adopt, shared)
    }

    /// The task from the parts of `file` other than its history, which `history` holds.
    fn assemble(file: TaskFile, history: StoredHistory, adopt: bool, shared: Arc<Shared>) -> Arc<Self> {
        let mut task = file.task;
        task.prompt_suggestions.clear();
        if let Some(spec) = shared.provider_metadata(&task.provider) {
            config::add_client_options(&spec, &mut task.config);
        }
        let mut wanted = file.wanted;
        let mut pending_model = file.pending_switch.or_else(|| {
            let id = file.pending_model?;
            let index = wanted.iter().position(|choice| choice.id == id)?;
            let model = wanted.remove(index);
            if let Some(value) = task.model.clone() {
                wanted.push(AgentConfigChoice { id, value });
            }
            let catalog = shared.paths.catalogs.cached(&shared, &task.provider);
            let candidate = catalog
                .config
                .iter()
                .find(|o| o.category.as_deref() == Some("model"))
                .and_then(|o| o.values.iter().find(|v| v.value == model.value))
                .cloned();
            let options = catalog.thought_levels.get(&model.value).cloned().unwrap_or_default();
            Some(PendingModel { model, candidate, options, choices: Vec::new(), retained_service_tier: None })
        });
        if let Some(pending) = &mut pending_model
            && pending.retained_service_tier.is_none()
            && shared.provider_metadata(&task.provider).is_some_and(|spec| spec.driver == provider::Driver::Codex)
        {
            pending.retained_service_tier = wanted.iter().find(|c| c.id == "service_tier").cloned();
        }
        Arc::new(Self {
            id: task.id.clone(),
            shared,
            state: Mutex::new(TaskState {
                task,
                session_id: file.session_id,
                history,
                wanted,
                pending_model,
                model_choice: 0,
                discovering_model: None,
                before: Arc::new(file.before),
                saved: file.saved,
                touched: file.touched.map(Arc::new),
                ide_saves: file.ide_saves,
                pending_rollback: file.pending_rollback,
                title_renamed: file.title_renamed,
                auto_title: file.auto_title,
                ephemeral: file.ephemeral,
                pending_native_fork: file.pending_native_fork,
                context_usage: file.context_usage,
                context_usage_epoch: 0,
                usage_revision: 0,
                context_usage_revision: 0,
                context_usage_request_seq: 0,
                context_usage_applied_seq: 0,
                busy: false,
                removing_worktree: false,
                autonomous: AutonomousTurn::Idle,
                pending_prompt: None,
                active_scheduled_turn: None,
                background_tasks: Vec::new(),
                background_outputs: HashMap::new(),
                waits: None,
                shell_context: Vec::new(),
                steers_requeued: Vec::new(),
                steers_unconfirmed: HashSet::new(),
                turn_start_seq: 0,
                turn_end_seq: Some(0),
                steer_sent_now: None,
                idle_since: None,
            }),
            live: Mutex::new(None),
            connecting_peer: Mutex::new(None),
            connecting: tokio::sync::Mutex::new(()),
            context_usage_flight: tokio::sync::Mutex::new(()),
            answering_questions: tokio::sync::Mutex::new(()),
            permissions: Mutex::new(HashMap::new()),
            next_permission: AtomicU32::new(1),
            replaying: AtomicBool::new(false),
            loading_session: Mutex::new(None),
            adopting_replay: AtomicBool::new(adopt),
            recorded_load: tokio::sync::watch::Sender::new(RecordedLoad::NotStarted),
            start_fresh: AtomicBool::new(false),
            send_now: AtomicBool::new(false),
            cancel_pending: AtomicBool::new(false),
            explicit_stop: AtomicBool::new(false),
            auto_resume_on_close: AtomicBool::new(false),
            force_resume_now: AtomicBool::new(false),
            network_poke: tokio::sync::Notify::new(),
            auto_resume_times: Mutex::new(VecDeque::new()),
            turn_started: AtomicBool::new(false),
            prompt_sent: AtomicBool::new(false),
            turns: AtomicU64::new(0),
            idle_epoch: AtomicU64::new(0),
            mcp_reload_pending: AtomicBool::new(false),
            skills_reload_pending: AtomicBool::new(false),
            memory_reload_pending: AtomicBool::new(false),
            config_sent: Mutex::new(HashSet::new()),
            dirty: Mutex::new(BTreeSet::new()),
            streamed: Mutex::new(Streamed::default()),
            flush_scheduled: AtomicBool::new(false),
            stderr: Mutex::new(VecDeque::new()),
            emitting: parking_lot::ReentrantMutex::new(()),
            saves_asked: AtomicU64::new(0),
            save_scheduled: AtomicBool::new(false),
            save_full: AtomicBool::new(false),
            file: Mutex::new(SavedFile::default()),
        })
    }
}

/// A task file from before a field existed, with that field's empty value.
pub(crate) fn upgrade(mut file: Value) -> Value {
    // Older imports kept their external title and had no local title or checkout baseline.
    let legacy_import = file["sessionId"].is_string()
        && file["titleRenamed"] == true
        && file["autoTitle"].is_null()
        && file["pendingNativeFork"].is_null()
        && file["before"].is_null()
        && file["task"]["comparison"].is_null()
        && file["task"]["automation"].is_null()
        && file["task"]["isolation"] == "local";
    if let Some(task) = file.get_mut("task").and_then(Value::as_object_mut) {
        task.entry("imported").or_insert(Value::Bool(legacy_import));
        for (key, empty) in [
            ("config", json!([])),
            ("commands", json!([])),
            ("usage", Value::Null),
            ("queue", json!([])),
            ("mcpOverrides", json!({})),
        ] {
            task.entry(key).or_insert(empty);
        }
    }
    for entry in file.get_mut("entries").and_then(Value::as_array_mut).into_iter().flatten() {
        upgrade_entry(entry);
    }
    file
}

/// Fills in what an entry saved by an earlier version leaves out.
fn upgrade_entry(entry: &mut Value) {
    if entry.get("type").and_then(Value::as_str) == Some("user")
        && let Some(e) = entry.as_object_mut()
    {
        e.entry("attachments").or_insert(json!([]));
    }
}
