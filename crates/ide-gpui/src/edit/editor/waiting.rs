//! Waiting until the host holds the text of a tab. The tab knows when that is so: it tells those who wait, and they
//! hear nothing more when it closes.

use super::*;
use futures::channel::oneshot;

/// What the host is waited for to have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HostText {
    /// The text of this many bytes. An edit that changes the length ends the wait: the caller's text is gone.
    Of(usize),
    /// Whatever text the editor has by then.
    Latest,
    /// This version of the document or a later one, with the editor showing it.
    Version(u32),
}

pub(super) struct Waiter {
    text: HostText,
    tell: oneshot::Sender<bool>,
}

impl DocView {
    /// Whether the host has `text`, as soon as that is known: `false` when it will not get it. An error means that the
    /// tab closed. Does not end by itself while the host is slow or out of reach.
    pub fn host_has(&mut self, text: HostText) -> oneshot::Receiver<bool> {
        let (tell, told) = oneshot::channel();
        self.waiting.push(Waiter { text, tell });
        self.tell_waiting();
        told
    }

    /// Answers those whose wait is over, and forgets those who gave up.
    pub(super) fn tell_waiting(&mut self) {
        for waiter in std::mem::take(&mut self.waiting) {
            let (len, version) = match waiter.text {
                HostText::Of(len) => (len, 0),
                HostText::Latest => (self.sync_len(), 0),
                HostText::Version(version) => (self.sync_len(), version),
            };
            match self.sync_state(len) {
                Some(has) if !has || self.sync_version() < version => {
                    if !waiter.tell.is_canceled() {
                        self.waiting.push(waiter);
                    }
                }
                // Nobody listens any more when the send fails.
                state => {
                    waiter.tell.send(state.is_some()).ok();
                }
            }
        }
    }
}
