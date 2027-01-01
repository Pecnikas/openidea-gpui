//! Builds of one project take turns.

use ide_core::{CancellationToken, IdeError, IdeResult};
use parking_lot::{Mutex, MutexGuard};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// One build at a time per project root. Two overlapping starts of the same
/// project (e.g. duplicate analyzer generations of one server, #10362) each
/// spawn a compile against the same `target/classes`, and the two processes
/// clear and overwrite each other's output. The later build waits here for its
/// turn instead of racing the one already running.
static BUILD_SLOTS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

pub(crate) fn build_slot(root: &Path) -> Arc<Mutex<()>> {
    let map = BUILD_SLOTS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    Arc::clone(map.lock().entry(key).or_default())
}

/// Waits for the project root's build turn. A cancelled build gives the turn
/// up without taking it.
pub(crate) fn acquire_build_turn<'a>(
    slot: &'a Mutex<()>,
    cancel: &CancellationToken,
    on_wait: impl FnOnce(),
) -> IdeResult<MutexGuard<'a, ()>> {
    acquire_turn(|| slot.try_lock(), cancel, on_wait)
}

pub(crate) fn acquire_turn<G>(
    try_lock: impl Fn() -> Option<G>,
    cancel: &CancellationToken,
    on_wait: impl FnOnce(),
) -> IdeResult<G> {
    let mut on_wait = Some(on_wait);
    loop {
        if let Some(guard) = try_lock() {
            return Ok(guard);
        }
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if let Some(said) = on_wait.take() {
            said();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Runs `f` inside the project root's unified build queue so Gradle Sync, Build Project,
/// Android App Run, and Android Preview compile/extract tasks never race each other.
pub fn with_build_slot<T>(
    root: &Path,
    cancel: &CancellationToken,
    on_wait: impl FnOnce(),
    f: impl FnOnce() -> IdeResult<T>,
) -> IdeResult<T> {
    let slot = build_slot(root);
    let _turn = acquire_build_turn(&slot, cancel, on_wait)?;
    f()
}
