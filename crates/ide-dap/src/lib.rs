//! Debug Adapter Protocol client.
//!
//! [`DebugManager`] owns every debug session plus the per-file breakpoint
//! store (independent of sessions; sent to each session during configuration
//! and updated live). Sessions emit `IdeEvent::Debug`; the UI then pulls
//! threads, frames, scopes and variables on demand.
//!
//! All lines and columns in this API are 0-based; the client tells adapters
//! `linesStartAt1`/`columnsStartAt1` and converts at this edge.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod adapter;
mod debug_server;
mod jvm;
mod launch;
mod manager;
mod model;
mod protocol;
mod session;
#[cfg(test)]
mod tests;

pub use adapter::js_cdp::JsResponseRule;
pub use adapter::js_debug::JsResponseBody;
pub use adapter::{attach, native, rebuild, rust_formatters, rust_syntax, swiftpm, unity};
pub use debug_server::DEBUG_SERVER_PREAMBLE;
pub use jvm::exception_classes::{ExceptionClassBreakpoint, ExceptionClassSupport};
pub use jvm::jvm_memory::*;
pub use jvm::stream_trace::{TracePhase, TraceProgress, TraceRun, TraceUnavailable};
pub use jvm::{coroutines, jdwp, kotlin, kotlin_lsp};
pub use launch::{FREE_PORT_PLACEHOLDER, launch_arguments};
pub use manager::start::RUN_LINK;
pub use manager::{DebugManager, SessionOwner};
pub use model::{
    Breakpoint, BreakpointState, DataBreakpoint, DataBreakpointInfo, DebugCapabilities, DebugCompletion,
    ExceptionFilter, FunctionBreakpoint, HotReloadReason, HotSwapResult, LaunchConfig, NOTEBOOK_ADAPTER,
    NOTEBOOK_CELL_SCHEME, Scope, SessionExceptionFilters, SessionInfo, StackFrame, StepInTarget, StepKind, ThreadInfo,
    Variable,
};
pub use protocol::HOT_CODE_REPLACE_ADAPTERS;
pub use session::connection;
pub use session::console::SessionConsole;
pub use session::disassembly::{Instruction, MAX_INSTRUCTIONS};
pub use session::memory::{MAX_READ, MemoryBlock};

/// The variables on top of the environment, which the tests of this process share.
#[cfg(all(test, unix))]
fn test_overlay() {
    ide_core::process::set_env_overlay(vec![("OPENIDEA_TEST_PREPARED".into(), Some("yes".into()))]);
}

/// IDE-side launch argument (never sent to the adapter): the crate a Cargo build's executable is the root of, so a
/// function breakpoint on `main` means that crate's `main`, not the C `main` rustc generates around it.
const RUST_CRATE: &str = "__rustCrate";
