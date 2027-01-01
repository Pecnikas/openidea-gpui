//! Command implementations shared by the desktop shell's IPC commands and the
//! remote server ([`crate::rpc`]): each takes the [`Host`], the calling window
//! and the command's arguments, and streams through [`Emit`] callbacks.

pub mod agent;
mod code;
pub mod db;
pub mod diesel;
mod dotnet;
mod execution;
mod files;
mod go;
pub mod http;
mod infra;
mod js;
mod jvm;
mod mobile;
pub mod notebook;
pub mod project;
mod python;
pub mod routes;
pub mod search;
mod settings;
mod toolchain;
pub mod vcs;

// The modules of the folders, under the paths the rest of the code names them by.
pub use code::{analysis, dependencies, lsp, nav, refactor, spell, syntax, yaml};
pub use dotnet::{assembly, csharp_unused, unity};
pub use execution::{coverage, debug, run, term};
pub use files::{bytes, doc, fs, history};
pub use go::{go_modules, go_playground, go_related, gojet};
pub use infra::{deploy, devcontainer, docker, env, host_metrics, ssh, web};
use js::ts_types;
pub use js::{bdd, string_keys};
pub(crate) use jvm::frameworks::ktor;
pub use jvm::frameworks::{jooq, koin, kotlin_grpc};
pub use jvm::{build, heap, java, jvm_icons, maven_placeholder, stream_trace, thread_dump};
pub(crate) use jvm::{library_classes, library_files};
pub use mobile::{android_preview, flutter, ios, xcode_bsp, xcode_clean, xcode_files};
use python::pytest_fixtures;
pub use python::{django, plots, pydantic_fields, pytest_fixture_types, python_stubs, rst};
pub use settings::{settings_import, settings_sync};
pub use toolchain::{scaffold, sdk, tools};
pub use vcs::{github, svn};

use crate::Host;
use ide_core::{IdeError, IdeResult};
use std::sync::Arc;

/// A stream of values to the caller (a Tauri channel, or channel notifications).
pub type Emit<T> = Arc<dyn Fn(T) + Send + Sync>;

/// A streaming argument: what the desktop shell passes as a Tauri channel and
/// the server as `channel` notifications.
pub struct Channel<T>(Emit<T>);

impl<T> Channel<T> {
    pub fn new(send: impl Fn(T) + Send + Sync + 'static) -> Self {
        Self(Arc::new(send))
    }

    /// Sends one value; never fails (a closed receiver drops it).
    pub fn send(&self, value: T) -> IdeResult<()> {
        (self.0)(value);
        Ok(())
    }
}

impl<T> Clone for Channel<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

// Every module that declares `#[command]`s, by domain name.
ide_command::domains!(
    agent: crate::ops::agent,
    analysis: crate::ops::analysis,
    android_preview: crate::ops::android_preview,
    assembly: crate::ops::assembly,
    build: crate::ops::build,
    bytes: crate::ops::bytes,
    coverage: crate::ops::coverage,
    db: crate::ops::db,
    debug: crate::ops::debug,
    dependencies: crate::ops::dependencies,
    deploy: crate::ops::deploy,
    django: crate::ops::django,
    doc: crate::ops::doc,
    doc_commands: crate::ops::doc::commands,
    docker: crate::ops::docker,
    env: crate::ops::env,
    flutter: crate::ops::flutter,
    fs: crate::ops::fs,
    github: crate::ops::github,
    go_modules: crate::ops::go_modules,
    go_playground: crate::ops::go_playground,
    go_related: crate::ops::go_related,
    gojet: crate::ops::gojet,
    heap: crate::ops::heap,
    history: crate::ops::history,
    host_metrics: crate::ops::host_metrics,
    http: crate::ops::http,
    ios: crate::ops::ios,
    java: crate::ops::java,
    jooq: crate::ops::jooq,
    jvm_icons: crate::ops::jvm_icons,
    koin: crate::ops::koin,
    kotlin_grpc: crate::ops::kotlin_grpc,
    lsp: crate::ops::lsp,
    mcp: crate::mcp::service,
    mcp_reports: crate::mcp::reports,
    nav: crate::ops::nav,
    notebook: crate::ops::notebook,
    plots: crate::ops::plots,
    plugins_commands: crate::plugins::commands,
    plugins_commit: crate::plugins::commit,
    plugins_index_ops: crate::plugins::index_ops,
    plugins_run_targets: crate::plugins::run_targets,
    plugins_search: crate::plugins::search,
    plugins_views: crate::plugins::views,
    project: crate::ops::project,
    refactor: crate::ops::refactor,
    rst: crate::ops::rst,
    routes: crate::ops::routes,
    run: crate::ops::run,
    run_commands: crate::ops::run::commands,
    scaffold: crate::ops::scaffold,
    sdk: crate::ops::sdk,
    sdk_container_php: crate::ops::sdk::container_php,
    sdk_container_python: crate::ops::sdk::container_python,
    search: crate::ops::search,
    search_commands: crate::ops::search::commands,
    spell: crate::ops::spell,
    diesel: crate::ops::diesel,
    ssh: crate::ops::ssh,
    svn: crate::ops::svn,
    stream_trace: crate::ops::stream_trace,
    syntax: crate::ops::syntax,
    term: crate::ops::term,
    thread_dump: crate::ops::thread_dump,
    tools: crate::ops::tools,
    unity: crate::ops::unity,
    vcs: crate::ops::vcs,
    vcs_commands: crate::ops::vcs::commands,
    web: crate::ops::web,
    xcode_bsp: crate::ops::xcode_bsp,
    xcode_clean: crate::ops::xcode_clean,
    xcode_files: crate::ops::xcode_files,
);

/// A blocking task that panicked or was cancelled, as the error a command returns.
pub(crate) fn join_error(e: tokio::task::JoinError) -> IdeError {
    IdeError::internal(e.to_string())
}

/// Runs blocking work (disk I/O, parsing, large copies) on the ambient runtime's blocking
/// pool, keeping it off the main thread and the async runtime's workers.
pub fn blocking<T: Send + 'static>(f: impl FnOnce() -> IdeResult<T> + Send + 'static) -> Blocking<T> {
    Blocking(BlockingState::Idle(None, Box::new(f)))
}

/// [`blocking`] for work that cannot fail: only a panic or cancellation is an error.
pub(crate) fn blocking_value<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Blocking<T> {
    blocking(move || Ok(f()))
}

impl Host {
    /// [`blocking`] on this host's runtime instead of the ambient one.
    pub fn blocking<T: Send + 'static>(&self, f: impl FnOnce() -> IdeResult<T> + Send + 'static) -> Blocking<T> {
        Blocking(BlockingState::Idle(Some(self.runtime.clone()), Box::new(f)))
    }
}

/// The future of [`blocking`]: the work starts when it is first polled, and goes on when the future is dropped.
///
/// A named type that doesn't carry the closure's type: an `async fn` would make every caller prove the closure's
/// bounds again for each `.await`, which was a third of this crate's borrow check.
pub struct Blocking<T>(BlockingState<T>);

type BlockingWork<T> = Box<dyn FnOnce() -> IdeResult<T> + Send>;

enum BlockingState<T> {
    /// Not polled yet: the runtime to run on (the ambient one if `None`) and the work.
    Idle(Option<tokio::runtime::Handle>, BlockingWork<T>),
    Running(tokio::task::JoinHandle<IdeResult<T>>),
    Done,
}

impl<T: Send + 'static> Future for Blocking<T> {
    type Output = IdeResult<T>;

    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        use std::task::Poll;
        let state = &mut self.0;
        *state = match std::mem::replace(state, BlockingState::Done) {
            BlockingState::Idle(Some(runtime), work) => BlockingState::Running(runtime.spawn_blocking(work)),
            BlockingState::Idle(None, work) => BlockingState::Running(tokio::task::spawn_blocking(work)),
            polled => polled,
        };
        let BlockingState::Running(task) = state else {
            panic!("`Blocking` polled after completion");
        };
        let Poll::Ready(joined) = std::pin::Pin::new(task).poll(cx) else {
            return Poll::Pending;
        };
        *state = BlockingState::Done;
        Poll::Ready(joined.map_err(join_error).and_then(|result| result))
    }
}

#[cfg(test)]
mod blocking_tests {
    use super::{blocking, blocking_value};
    use crate::{Host, HostConfig};
    use ide_core::error::ErrorKind;
    use ide_core::{IdeError, IdeResult};
    use std::sync::Arc;

    fn runtime(name: &str) -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name(name).enable_all().build().unwrap()
    }

    fn thread_name() -> String {
        std::thread::current().name().unwrap_or_default().to_owned()
    }

    fn assert_panic(error: &IdeError) {
        assert_eq!(error.kind, ErrorKind::Internal);
        assert!(error.data.is_none());
        // tokio's JoinError text: `task <id> panicked with message "boom"` (the id varies).
        assert!(error.message.starts_with("task "), "{}", error.message);
        assert!(error.message.ends_with(" panicked with message \"boom\""), "{}", error.message);
    }

    fn host_on(handle: tokio::runtime::Handle, base: &std::path::Path) -> Host {
        Host::new(HostConfig {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            local_data_dir: base.join("local"),
            languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Arc::default(),
            sink_for: Box::new(|_| Arc::new(|_| {})),
            owner: |w| w,
            runtime: handle,
            project_environment: false,
        })
    }

    #[test]
    fn blocking_returns_the_value_and_passes_the_closure_error_through() {
        runtime("ambient").block_on(async {
            assert_eq!(blocking(|| Ok(7)).await.unwrap(), 7);
            let error = blocking::<()>(|| Err(IdeError::invalid("nope"))).await.unwrap_err();
            assert_eq!((error.kind, error.message.as_str()), (ErrorKind::InvalidInput, "nope"));
        });
    }

    #[test]
    fn blocking_starts_at_the_first_poll_and_not_before() {
        use std::sync::atomic::{AtomicBool, Ordering};
        runtime("ambient").block_on(async {
            let ran = Arc::new(AtomicBool::new(false));
            let flag = ran.clone();
            let work = blocking(move || {
                flag.store(true, Ordering::SeqCst);
                Ok(())
            });
            // Long enough for a blocking thread to have taken the work, had it been handed over.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            assert!(!ran.load(Ordering::SeqCst));
            work.await.unwrap();
            assert!(ran.load(Ordering::SeqCst));
        });
    }

    #[test]
    fn blocking_maps_a_panic_to_an_internal_error() {
        runtime("ambient").block_on(async {
            assert_panic(&blocking::<()>(|| panic!("boom")).await.unwrap_err());
        });
    }

    #[test]
    fn blocking_runs_on_the_ambient_runtime() {
        let name = runtime("ambient").block_on(async { blocking(|| Ok(thread_name())).await.unwrap() });
        assert_eq!(name, "ambient");
    }

    #[test]
    fn blocking_value_returns_the_value_and_maps_a_panic() {
        runtime("ambient").block_on(async {
            assert_eq!(blocking_value(thread_name).await.unwrap(), "ambient");
            assert_panic(&blocking_value::<()>(|| panic!("boom")).await.unwrap_err());
        });
    }

    #[test]
    fn host_blocking_runs_on_the_hosts_runtime_not_the_ambient_one() {
        let (ambient, hosts) = (runtime("ambient"), runtime("hosts"));
        let temp = tempfile::tempdir().unwrap();
        let host = host_on(hosts.handle().clone(), temp.path());
        ambient.block_on(async {
            assert_eq!(host.blocking(|| Ok(thread_name())).await.unwrap(), "hosts");
            assert_eq!(host.blocking(|| IdeResult::Ok(7)).await.unwrap(), 7);
            let error = host.blocking::<()>(|| Err(IdeError::invalid("nope"))).await.unwrap_err();
            assert_eq!((error.kind, error.message.as_str()), (ErrorKind::InvalidInput, "nope"));
            assert_panic(&host.blocking::<()>(|| panic!("boom")).await.unwrap_err());
        });
    }
}
