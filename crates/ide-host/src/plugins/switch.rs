//! Whether the product has plugins. While it has none, no plugin host is made: what users installed or linked before
//! stays on disk, and nothing of it is loaded, run, offered or updated.

use std::sync::atomic::{AtomicBool, Ordering};

/// The one switch. With `true` the app, `openidea-server` and the MCP server have plugins again; the release workflow
/// then has to publish them too (`packaging/README.md`).
pub const PLUGINS_ENABLED: bool = false;

static ENABLED: AtomicBool = AtomicBool::new(PLUGINS_ENABLED);

/// Whether this process has plugins.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// [`enabled`] for the start of a process, which says in the log that plugins are off.
pub fn enabled_at_start() -> bool {
    if !enabled() {
        tracing::info!("this version has no plugins; installed and linked ones are left as they are");
    }
    enabled()
}

/// Gives this process plugins: the tests of the plugin code run as if [`PLUGINS_ENABLED`] were `true`.
#[doc(hidden)]
pub fn enable_for_tests() {
    ENABLED.store(true, Ordering::Relaxed);
}
