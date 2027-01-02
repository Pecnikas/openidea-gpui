//! Shared vocabulary for every OpenIDEA crate.
//!
//! Anything that crosses a crate boundary or the IPC boundary lives here, so
//! feature crates depend on `ide-core` and never on each other's internals.
//! All IPC-facing types derive `specta::Type`.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

mod config;
mod encoding;
mod files;
mod ipc;
mod processes;
mod project;
mod toolchains;

pub mod addresses;
pub mod error;
pub mod event;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzz;
pub mod ids;
pub mod memory;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod needs;
pub mod platform;
pub mod redact;
pub mod task;
pub mod updates;

pub use config::{editor_settings, inspection_settings, proxy_settings, remote_settings, settings, workflow_settings};
pub use encoding::text::*;
pub use encoding::{json, jsonc, text, utf8};
pub use error::{IdeError, IdeResult};
pub use event::{EventSink, IdeEvent, NullSink, SharedSink};
pub use files::subtrees::Subtrees;
pub use files::{
    atomic_file, host_path, ignored, network_path, private_temp, real_path, replace, subtrees, user_file, wsl,
};
pub use ids::*;
pub use ipc::ipc_bytes::IpcBytes;
pub use ipc::ipc_path::IpcPath;
pub use ipc::{ipc_bytes, ipc_path};
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub use processes::script;
pub use processes::{cli_process, input, locale, output_encoding, output_rate, process, pty};
pub use project::{folders, project_dir, project_env, project_roots};
pub use tokio_util::sync::CancellationToken;
pub use toolchains::{
    build_jobs, cmake_file_api, container, go, gradle, jar_manifest, java_runtime, maven_config, tool_path,
    version_managers,
};
