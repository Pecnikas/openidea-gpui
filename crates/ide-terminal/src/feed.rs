//! Sessions whose far end is not a local process.

use crate::output::{ByteBudget, Msg, OutputReceiver, OutputSender};
use ide_core::IdeResult;

use std::sync::mpsc;

/// A terminal whose shell runs elsewhere (an SSH channel). Its output and exit
/// arrive through the [`TerminalFeed`] paired with it by [`feed`].
pub trait TerminalChannel: Send + Sync {
    fn write(&self, data: &[u8]) -> IdeResult<()>;
    fn resize(&self, cols: u16, rows: u16) -> IdeResult<()>;
    /// Hangs up; the exit is still reported through the feed.
    fn close(&self);
}

/// Where a [`TerminalChannel`] reports its output and exit.
#[derive(Clone)]
pub struct TerminalFeed(pub(crate) OutputSender);

impl TerminalFeed {
    pub fn output(&self, data: &[u8]) {
        // A remote feed is called from a Tokio task: tell the runtime to park this worker
        // so the byte-budget wait cannot starve other tasks (it spawns a replacement).
        // Native PTY output comes from a dedicated thread, which blocks directly.
        if matches!(
            tokio::runtime::Handle::try_current(),
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        ) {
            tokio::task::block_in_place(|| self.0.data(data));
        } else {
            self.0.data(data);
        }
    }

    pub fn exited(&self, code: Option<i32>) {
        self.0.exited(code);
    }
}

/// The receiving end of a [`TerminalFeed`], handed to [`TerminalManager::attach`].
pub struct FeedReceiver {
    rx: Option<mpsc::Receiver<Msg>>,
    pub(crate) budget: Option<ByteBudget>,
}

impl FeedReceiver {
    pub(crate) fn into_parts(mut self) -> OutputReceiver {
        OutputReceiver {
            rx: self.rx.take().expect("feed not already attached"),
            budget: self.budget.take().expect("feed not already attached"),
        }
    }
}

impl Drop for FeedReceiver {
    fn drop(&mut self) {
        // A channel that never attached must not leave its producers blocked on the budget.
        if let Some(budget) = self.budget.take() {
            budget.close();
        }
    }
}

/// A feed for a channel that is about to be opened.
pub fn feed() -> (TerminalFeed, FeedReceiver) {
    let (tx, rx) = mpsc::channel();
    let budget = ByteBudget::default();
    (TerminalFeed(OutputSender { tx, budget: budget.clone() }), FeedReceiver { rx: Some(rx), budget: Some(budget) })
}
