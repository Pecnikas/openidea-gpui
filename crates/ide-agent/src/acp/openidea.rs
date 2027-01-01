//! Our own additions to ACP, spoken with the agents in [`crate::native`].

use serde_json::{Value, json};

/// A native agent's own update: it is about to retry a failed API request (see [`AgentRetry`]).
pub(crate) const RETRY_UPDATE: &str = "openidea_retry";

/// A native agent's own update: the usage limits of its account (see [`AgentLimit`]).
pub(crate) const LIMITS_UPDATE: &str = "openidea_limits";

/// A native agent's own update: the background tasks its session runs
/// (see [`TaskState::background_tasks`]).
pub(crate) const BACKGROUND_TASKS_UPDATE: &str = "openidea_background_tasks";

/// The file a background task's output goes to; null until the agent reports it.
pub(crate) const OUTPUT_PATH: &str = "outputPath";

/// Marks a background task that keeps its task `Running`: a subagent whose end is always reported.
pub(crate) const CHILD_SESSION: &str = "childSession";

/// A turn the agent started on its own (for example, on a background wake) began or ended.
pub(crate) const SESSION_STATE_UPDATE: &str = "openidea_session_state";

/// A native agent's diagnostic, including warnings emitted before a session exists.
pub(crate) const WARNING_NOTIFICATION: &str = "_openidea/warning";

/// The agent took a steered message (`{ sessionId, id }`) that waited for it into its turn.
pub(crate) const STEER_TAKEN_NOTIFICATION: &str = "_openidea/steer_taken";

/// The agent dropped a steered message (`{ sessionId, id }`) that waited for it.
pub(crate) const STEER_DROPPED_NOTIFICATION: &str = "_openidea/steer_dropped";

/// Asks the agent to take the steered message `id` that waits for it at once.
pub(crate) const STEER_NOW_METHOD: &str = "_openidea/steer_now";

pub(crate) fn client_info() -> Value {
    json!({ "name": "OpenIDEA", "version": env!("CARGO_PKG_VERSION") })
}
