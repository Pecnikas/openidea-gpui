//! The newest run of a tool for each file or project: a newer one stops the one running, whose answer is dropped.

use ide_core::CancellationToken;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(super) struct Newest {
    started: AtomicU64,
    running: Mutex<HashMap<PathBuf, (u64, CancellationToken)>>,
}

impl Newest {
    /// Starts a run for `key` and stops the one still running: its number, later runs have higher ones, and its token.
    pub(super) fn begin(&self, key: &Path) -> (u64, CancellationToken) {
        let number = self.started.fetch_add(1, Ordering::Relaxed) + 1;
        let token = CancellationToken::new();
        if let Some((_, older)) = self.running.lock().insert(key.to_path_buf(), (number, token.clone())) {
            older.cancel();
        }
        (number, token)
    }

    /// Whether run `number` of `key` is still the newest; it is over either way.
    pub(super) fn end(&self, key: &Path, number: u64) -> bool {
        let mut running = self.running.lock();
        let newest = running.get(key).is_some_and(|(n, _)| *n == number);
        if newest {
            running.remove(key);
        }
        newest
    }
}
