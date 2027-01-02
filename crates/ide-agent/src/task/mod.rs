//! One agent conversation: its process, session, turns and saved file.

pub(crate) mod attribution;
pub(crate) mod background;
pub(crate) mod cancel;
pub(crate) mod client;
pub(crate) mod config;
pub(crate) mod requests;
pub(crate) mod session;
pub(crate) mod state;
mod status;
pub(crate) mod store;
pub(crate) mod stream;
pub(crate) mod turn;
pub(crate) mod update;

use crate::conversation::Session;
use crate::manager::shared::Shared;
use crate::model::{AgentCapabilities, Isolation};
use crate::providers::provider;
use crate::{acp, worktree};
use ide_jsonrpc::{Peer, RpcError};
use parking_lot::Mutex;
use requests::PendingRequest;
use session::recorded::RecordedLoad;
use state::TaskState;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use store::save::SavedFile;
use stream::Streamed;
use turn::failure::with_details;

pub(crate) struct McpNonceOwner {
    pub(crate) task_id: String,
    pub(crate) peer: Peer,
}

pub(crate) struct McpSessionNonceGuard {
    nonces: Arc<Mutex<HashMap<String, McpNonceOwner>>>,
    pub(crate) nonce: String,
}

impl Drop for McpSessionNonceGuard {
    fn drop(&mut self) {
        self.nonces.lock().remove(&self.nonce);
    }
}

/// A running agent and its session.
#[derive(Clone)]
pub(crate) struct Live {
    pub(crate) provider: String,
    pub(crate) driver: provider::Driver,
    sign_in_message: String,
    pub(crate) peer: acp::Conn,
    pub(crate) session: String,
    pub(crate) capabilities: AgentCapabilities,
    /// `promptCapabilities.embeddedContext`: referenced files are sent with their text.
    embedded: bool,
    /// `session/load`: the process can be stopped between turns and the session reloaded.
    pub(crate) resumable: bool,
    pub(crate) init: acp::Negotiated,
    pub(crate) mcp_nonce: Option<Arc<McpSessionNonceGuard>>,
}

pub(crate) struct Task {
    pub(crate) id: String,
    pub(crate) shared: Arc<Shared>,
    pub(crate) state: Mutex<TaskState>,
    pub(crate) live: Mutex<Option<Live>>,
    /// Peer currently running `open_session` before it is published to `live`, so `kill()`
    /// can terminate it immediately during shutdown, archive or delete.
    connecting_peer: Mutex<Option<Peer>>,
    /// Serializes starting the agent.
    pub(crate) connecting: tokio::sync::Mutex<()>,
    /// Coalesces background and pre-idle-release `_openidea/context_usage` snapshots.
    context_usage_flight: tokio::sync::Mutex<()>,
    /// Serializes replies from multiple windows to the same async question.
    pub(crate) answering_questions: tokio::sync::Mutex<()>,
    /// Unanswered permission requests and forms, by the `id` of their `AgentEntry::Permission`.
    pub(crate) permissions: Mutex<HashMap<u32, PendingRequest>>,
    next_permission: AtomicU32,
    /// Set while `session/load` replays the session's history.
    pub(crate) replaying: AtomicBool,
    /// During replay the new peer hasn't been published to `live` yet.
    pub(crate) loading_session: Mutex<Option<String>>,
    /// The task has a session but none of its history (an imported session): the next load's
    /// replay becomes the task's history instead of being dropped.
    pub(crate) adopting_replay: AtomicBool,
    /// The background load of the recorded session in this run (see `load_recorded_session`).
    pub(crate) recorded_load: tokio::sync::watch::Sender<RecordedLoad>,
    /// The saved session failed to load and the user was told: the next start opens a new one.
    pub(crate) start_fresh: AtomicBool,
    /// The current turn is being cancelled to send the first queued message right away.
    pub(crate) send_now: AtomicBool,
    /// The user stopped the current turn. A stop that reaches the agent before it took the
    /// prompt can be ignored, so it is sent again once the turn shows signs of life.
    cancel_pending: AtomicBool,
    /// Set when the user explicitly clicked Stop (rather than steering/shutting down), so an
    /// active turn or network retry wait settles to plain `Ready` instead of `Failed`/`Interrupted`.
    explicit_stop: AtomicBool,
    /// One-shot flag armed from the Close/Quit guard dialog so `finish_shutdown` records
    /// `auto_resume_once: true` on the interrupted task.
    pub(crate) auto_resume_on_close: AtomicBool,
    /// Wakes `wait_for_network` immediately for an explicit user "Resume Now".
    pub(crate) force_resume_now: AtomicBool,
    /// Notified on browser `online`, explicit Stop, Resume Now, or recovery window edits.
    pub(crate) network_poke: tokio::sync::Notify,
    /// Sliding-window timestamps of automatic resumes to guard against crash/retry loops.
    auto_resume_times: Mutex<VecDeque<f64>>,
    /// The agent reported something for the current turn.
    pub(crate) turn_started: AtomicBool,
    /// `session/prompt` has been dispatched for the current turn (clears while opening a session).
    pub(crate) prompt_sent: AtomicBool,
    /// Turns sent so far: an idle release scheduled before the latest one is void.
    pub(crate) turns: AtomicU64,
    /// Bumped when the agent's last background task finishes: an idle release scheduled
    /// before that is void, the usual delay starts over from the report.
    pub(crate) idle_epoch: AtomicU64,
    /// Turned on when per-session MCP overrides changed while a turn was busy; dropped once idle.
    pub(crate) mcp_reload_pending: AtomicBool,
    /// Turned on when per-session skill overrides changed while a turn was busy; dropped once idle.
    pub(crate) skills_reload_pending: AtomicBool,
    /// Turned on when per-session memory overrides changed while a turn was busy; dropped once idle.
    pub(crate) memory_reload_pending: AtomicBool,
    /// Settings already sent this session (`(option, value)`), so a refusal is not retried.
    config_sent: Mutex<HashSet<(String, String)>>,
    pub(crate) dirty: Mutex<BTreeSet<(Session, usize)>>,
    /// What was last sent of the entries that stream, so the next flush sends the rest.
    pub(crate) streamed: Mutex<Streamed>,
    flush_scheduled: AtomicBool,
    stderr: Mutex<VecDeque<String>>,
    /// Held while the task's state is sent to the views (reentrant: a sink may change the task).
    emitting: parking_lot::ReentrantMutex<()>,
    /// Saves asked for (see `persist`); the file holds those up to `file.saved`.
    saves_asked: AtomicU64,
    save_scheduled: AtomicBool,
    /// A coalesced save must rewrite the whole task file, not only the subagent sidecar.
    save_full: AtomicBool,
    /// Held while the file is written, so saves land in order and none follows a delete.
    pub(crate) file: Mutex<SavedFile>,
}

impl Task {
    pub(crate) fn base(&self) -> worktree::TaskBase {
        let s = self.state.lock();
        let cwd = s.task.cwd.0.clone();
        match s.task.isolation {
            Isolation::Local => crate::worktree::changes::TaskBase::Local { cwd, start: s.task.base_commit.clone() },
            Isolation::Worktree => crate::worktree::changes::TaskBase::Worktree {
                cwd,
                base: s.task.base_commit.clone().unwrap_or_else(|| "HEAD".into()),
            },
        }
    }

    /// A user-facing message for a failed request, with the agent's last stderr lines when it died.
    pub(crate) fn describe(&self, e: RpcError) -> String {
        let warming = acp::service_warming_up(&e);
        match e {
            RpcError::Closed => {
                let tail: Vec<String> = self.stderr.lock().iter().cloned().collect();
                if tail.is_empty() {
                    "The agent process exited.".into()
                } else {
                    format!("The agent process exited:\n{}", tail.join("\n"))
                }
            }
            RpcError::Server { message, data, .. } => {
                let text = with_details(message, data.as_ref());
                if warming {
                    format!("{text}\n\nThe agent hasn't finished starting up. Try again in a moment.")
                } else {
                    text
                }
            }
            RpcError::Timeout => "The agent timed out. Try again in a moment.".into(),
            e => e.to_string(),
        }
    }
}

pub(crate) fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}
