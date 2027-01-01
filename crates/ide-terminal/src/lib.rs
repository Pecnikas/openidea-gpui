//! Integrated terminal sessions over a native PTY, or over a [`TerminalChannel`]
//! such as an SSH shell. Rendering is up to the client.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

mod busy;
mod completion;
mod feed;
mod fish;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzz;
mod history;
mod integration;
mod kill;
mod manager;
mod output;
mod scrollback;
mod shell;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod win;

pub use completion::{FishLine, TerminalCompletionRequest, TerminalSuggestion, TerminalSuggestionKind, complete};
pub use feed::{FeedReceiver, TerminalChannel, TerminalFeed, feed};
pub use history::history;
use ide_core::TerminalId;
pub use manager::{DetachedTerminals, TerminalExitHook, TerminalManager};
pub use scrollback::parse_file_url_path as file_url_path;
use serde::{Deserialize, Serialize};
pub use shell::{available_shells, default_shell_path, resolve_shell};
use specta::Type;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TerminalOptions {
    pub cwd: ide_core::IpcPath,
    /// Defaults to the user's login shell (passwd entry, then `$SHELL`; PowerShell or `COMSPEC` on Windows).
    pub shell: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    /// Make zsh / bash / fish report their working directory (OSC 7) at every prompt.
    #[serde(default)]
    #[specta(optional)]
    pub shell_integration: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInfo {
    pub id: TerminalId,
    pub title: String,
    pub pid: Option<u32>,
}

/// Live terminal session state for reattaching across window reconnects.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSessionInfo {
    pub id: TerminalId,
    pub title: String,
    pub pid: Option<u32>,
    pub cwd: String,
    pub app_title: Option<String>,
    pub command_running: bool,
}

/// Snapshot and live binding returned when reattaching to an existing session.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TerminalAttach {
    pub session: TerminalSessionInfo,
    pub buffered: String,
}
