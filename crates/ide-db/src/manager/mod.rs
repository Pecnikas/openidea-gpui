//! The [`DbManager`]: the data sources of a project and their connections.

pub(crate) mod access;
mod completion;
mod ddl;
mod execute;
mod pages;
mod plugin_sources;
pub(crate) mod route;
pub(crate) mod schema;
pub(crate) mod sources;
#[cfg(test)]
mod tests;
pub mod tool_connection;
mod transaction;
mod tunnel_approval;

use crate::conn::QueryResult;
use crate::console::history;
use crate::console::history::HistoryStore;
use crate::console::manual_session::Session;
use crate::engine::jdbc;
use crate::source::secrets::SecretStore;
use crate::source::{DataSource, watch};
use crate::{catalog, conn};
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_ssh::SshManager;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, mpsc};

/// Connections of one project's data sources, keyed by connection target (see [`split_target`]).
pub struct DbManager {
    pub(crate) root: PathBuf,
    pub(crate) pools: Mutex<HashMap<String, Arc<route::ConnectionSlot>>>,
    pub(crate) routes: route::Routes,
    pub(crate) local_external_tunnels: bool,
    /// App-wide SSH connections and host-key trust.
    ssh: Arc<SshManager>,
    /// JDKs for custom JDBC drivers, asked on every connect ([`DbManager::with_jdbc_jdks`]).
    jdbc_jdks: jdbc::JdkCandidates,
    pub(crate) saved_passwords: Arc<SecretStore>,
    /// Directory of the global data sources and their saved passwords ([`DbManager::with_global_sources`]).
    pub(crate) global: Option<(PathBuf, Arc<SecretStore>)>,
    history: Arc<HistoryStore>,
    /// What introspection read of each data source, kept between runs.
    catalogs: catalog::CatalogStore,
    /// Records executed statements in the history off the async threads, in order; its thread
    /// starts with the first statement.
    recorder: OnceLock<mpsc::Sender<history::Statement>>,
    /// Passwords entered this session (not saved, or not yet), by credential key.
    pub(crate) session_passwords: Mutex<HashMap<String, String>>,
    /// Manual-commit data sources, each with the connection of its open
    /// transaction (taken by the first statement after a commit / rollback).
    pub(crate) sessions: Mutex<HashMap<String, Session>>,
    /// Result pages read on from where the previous page stopped, not by running the statement again.
    pub(crate) cursors: conn::Cursors,
    pub(crate) workspace_run: tokio::sync::Mutex<()>,
    /// The data sources as last read from disk, for [`DbManager::reconcile_sources`]
    /// (`None` until the watch of [`DbManager::watch_sources`] starts).
    on_disk: Mutex<Option<Vec<DataSource>>>,
    watch: Mutex<SourceFiles>,
}

/// The watch of the data source files ([`DbManager::watch_sources`]).
#[derive(Default)]
struct SourceFiles {
    /// A subscriber arriving after the first read must also cover existing connections.
    requested: bool,
    /// Whom to tell about edits, until the first reading of the sources starts the watch.
    waiting: Option<Box<dyn Fn() + Send>>,
    running: Option<watch::SourcesWatch>,
}

/// A SQL editor's connection identity within the owning project's lifetime.
#[derive(Clone, Copy)]
pub struct ConsoleId<'a> {
    pub window: &'a str,
    pub path: &'a str,
    expected_manual: Option<bool>,
    /// Keeps its connection from the first statement on, not from the first that needs one.
    pub(crate) script: bool,
}

impl<'a> ConsoleId<'a> {
    pub const fn new(window: &'a str, path: &'a str) -> Self {
        Self { window, path, expected_manual: None, script: false }
    }

    /// A run of statements outside any console, `run` naming it uniquely in `window`. It runs on one
    /// connection, as each database's own client runs a script, and releasing it with
    /// [`DbManager::release_target_console`] closes that connection instead of returning it to the
    /// pool with the session state the script left.
    pub const fn script(window: &'a str, run: &'a str) -> Self {
        Self { window, path: run, expected_manual: None, script: true }
    }

    pub fn expecting_manual(mut self, manual: Option<bool>) -> Self {
        self.expected_manual = manual;
        self
    }
}

fn postgres_console_mode_changed() -> IdeError {
    IdeError::new(
        ErrorKind::OutOfSync,
        "PostgreSQL console transaction mode changed. Set the mode again before running SQL.",
    )
}

fn reject_duck_lake_password(password: Option<&str>) -> IdeResult<()> {
    if password.is_some_and(|p| !p.is_empty()) {
        return Err(IdeError::invalid("DuckLake uses a catalog file or named secret without a JDBC or SSH password"));
    }
    Ok(())
}

/// Says which leg failed when the database is unreachable from the SSH host.
pub(crate) fn through_tunnel(e: IdeError, source: &DataSource, via: Option<&str>) -> IdeError {
    let Some(via) = via.filter(|_| e.kind == ErrorKind::Io) else { return e };
    let port = source.port.or(source.driver.default_port()).unwrap_or_default();
    IdeError::new(
        ErrorKind::Io,
        format!("{} through the SSH tunnel ({}:{port} as seen from {via})", e.message, source.host),
    )
}

impl DbManager {
    /// `passwords` / `history` are the app-wide files of saved passwords
    /// ([`SecretStore`]) and query history ([`HistoryStore`]).
    pub fn new(root: PathBuf, passwords: PathBuf, history: PathBuf, ssh: Arc<SshManager>) -> Self {
        // Beside the query history, in the app data directory.
        let catalogs = history.parent().unwrap_or(&root).join("db-catalogs");
        let catalogs = catalog::CatalogStore::new(catalogs, &root);
        let history = Arc::new(HistoryStore::new(history, &root));
        Self {
            saved_passwords: Arc::new(SecretStore::new(passwords, &root)),
            global: None,
            history,
            catalogs,
            recorder: OnceLock::new(),
            root,
            pools: Mutex::default(),
            routes: Mutex::default(),
            local_external_tunnels: false,
            ssh,
            jdbc_jdks: Arc::new(|| ide_sdk::java::installed_jdks().to_vec()),
            session_passwords: Mutex::default(),
            on_disk: Mutex::default(),
            watch: Mutex::default(),
            sessions: Mutex::default(),
            cursors: crate::conn::cursor::Cursors::default(),
            workspace_run: tokio::sync::Mutex::new(()),
        }
    }

    /// Which JDKs custom JDBC drivers try, best first; by default the installed ones.
    pub fn with_jdbc_jdks(mut self, candidates: impl Fn() -> Vec<ide_sdk::java::Jdk> + Send + Sync + 'static) -> Self {
        self.jdbc_jdks = Arc::new(candidates);
        self
    }

    pub(crate) fn jdk_candidates(&self) -> jdbc::JdkCandidates {
        self.jdbc_jdks.clone()
    }

    /// Also lists the global data sources stored in `dir` (the app data directory).
    pub fn with_global_sources(mut self, dir: PathBuf) -> Self {
        let passwords = self.saved_passwords.scoped(&dir);
        self.global = Some((dir, Arc::new(passwords)));
        self
    }

    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        id: &str,
        statement: &str,
        skip: usize,
        max_rows: usize,
        cancel: &CancellationToken,
        schema: Option<&str>,
        console: Option<ConsoleId<'_>>,
    ) -> IdeResult<QueryResult> {
        self.run_paged(id, statement, skip, max_rows, cancel, schema, console, true, false, None).await
    }

    async fn connection_cancellable(&self, id: &str, cancel: &CancellationToken) -> IdeResult<route::Connection> {
        if let Some(connection) = self.opened_connection(id).filter(|c| !c.is_closed()) {
            return Ok(connection);
        }
        cancellable(cancel, self.connection(id)).await
    }
}

async fn cancellable<T>(
    cancel: &CancellationToken,
    fut: impl std::future::Future<Output = IdeResult<T>>,
) -> IdeResult<T> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(IdeError::cancelled()),
        result = fut => result,
    }
}
