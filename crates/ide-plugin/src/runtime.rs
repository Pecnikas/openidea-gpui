//! Wasmtime glue for the `openidea:plugin@1.0.0` world (`wit/`): one shared
//! engine, one `Store` per plugin. Everything a call may do outside the
//! sandbox goes through [`HostApi`], implemented by the host; the imports
//! themselves are in `wit_host`.

mod engine;
mod events;
mod language_features;
mod providers;
mod runs;
mod syntax;
mod views;
use crate::limiter::PluginLimiter;
use crate::plugin_stderr::{DrainedStderr, LOG_CAP, PluginStderr};
use crate::types::{
    CodeAction, CommitDraft, CommitProblem, CompletionItem, ConsoleLinkRule, FileOperation, InlineSuggestion,
    LineMarker, Location, PluginCompletionItemRef, PluginHover, PluginInlayHint, PluginResolvableCompletionList,
    PrepareRenameResult, ProviderDocument, SemanticToken, SymbolInfo,
};
use crate::types::{
    EventKind, HostError, HttpRequest, HttpResponse, HttpStreamHead, Invocation, Limits, NotificationLevel,
    ProcessChunk, ProcessCommand, ProcessOutput, Prompt, RepositoryStatus, StatusItem, SyntaxFold, SyntaxSymbol,
    SyntaxToken, WorkbenchEvent,
};
use crate::types::{
    FieldValue, ServiceLog, ServiceLogToggle, ServicePane, ServiceTab, TableSort, View, ViewBody, ViewButton,
    ViewEvent, ViewField, ViewListItem, ViewTable, ViewTreeItem, Viewport,
};
use crate::wit_host::api_provider_bindings::exports::openidea::plugin::api_provider as wit_api_provider;
use crate::wit_host::completion_list_bindings::exports::openidea::plugin::completion_list_provider as wit_cl;
use crate::wit_host::completion_resolve_bindings::exports::openidea::plugin::completion_resolve_provider as wit_cr;
use crate::wit_host::hover_actions_bindings::exports::openidea::plugin::hover_actions as wit_hia;
use crate::wit_host::injections_bindings::exports::openidea::plugin::injections as wit_inj;
use crate::wit_host::inline_suggestions_bindings::exports::openidea::plugin::inline_suggestions_provider as wit_is;
use crate::wit_host::language_features_bindings::exports::openidea::plugin::language_features as wit_lf;
use crate::wit_host::project_view_bindings::exports::openidea::plugin::project_view_inline_provider as wit_pvi;
use crate::wit_host::project_view_bindings::exports::openidea::plugin::project_view_provider as wit_pvp;
use crate::wit_host::rename_bindings::exports::openidea::plugin::rename_provider as wit_rename;
use crate::wit_host::rename_policy_bindings::exports::openidea::plugin::rename_policy_provider as wit_rename_policy;
use crate::wit_host::run_anything_bindings::exports::openidea::plugin::run_anything_provider as wit_ra;
use crate::wit_host::run_config_completion_bindings::exports::openidea::plugin::run_configuration_completion as wit_rcc;
use crate::wit_host::run_target_validation_bindings::exports::openidea::plugin::run_target_validation as wit_rtv;
use crate::wit_host::search_bindings::exports::openidea::plugin::search_provider as wit_search;
use crate::wit_host::{
    bindings, commit_checks_bindings, details_bindings, endpoints_bindings, file_actions_bindings, hover_bindings,
    indexing_bindings, inlay_bindings, providers_bindings, semantic_bindings, syntax_bindings,
    syntax_decoration_bindings, views_bindings,
};
#[cfg(test)]
pub(crate) use engine::Lazy;
pub(crate) use engine::link_error;
pub use engine::{PluginEngine, check_api, component_api, host_api};
#[cfg(test)]
pub(crate) use events::event_to_wit;
use ide_core::CancellationToken;
use ide_core::ipc_path::to_ipc;
use ide_extension::Capability;
use parking_lot::Mutex;
pub(crate) use providers::{MAX_PROVIDER_ITEMS, edit_from_wit};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
#[cfg(test)]
pub(crate) use views::view_from_wit;
pub(crate) use views::{MAX_VIEW_ITEMS, event_to_wit_view};
use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store, UpdateDeadline};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::wit_host::editor_tab_title_bindings::exports::openidea::plugin::editor_tab_title_provider as wit_tab;
use crate::wit_host::execution_configurations_bindings::exports::openidea::plugin::execution_configurations as wit_exec;
use crate::wit_host::execution_configurations_bindings::openidea::plugin::launch_configurations as wit_exec_launch;
use crate::wit_host::hover_append_bindings::exports::openidea::plugin::hover_append_provider as wit_ha;
use crate::wit_host::launch_configurations_bindings::exports::openidea::plugin::launch_configurations as wit_launch;
use crate::wit_host::run_configurations_bindings::exports::openidea::plugin::run_configurations as wit_configs;
use crate::wit_host::test_results_bindings::exports::openidea::plugin::test_results as wit_tests;
use bindings::openidea::plugin::events as wit_events;
use bindings::openidea::plugin::project_view_types as wit_pv;
use bindings::openidea::plugin::run as wit_run;
use bindings::openidea::plugin::types as wit_types;
use commit_checks_bindings::exports::openidea::plugin::commit_checker as wit_cc;
use details_bindings::exports::openidea::plugin::detail_provider as wit_detail;
use details_bindings::openidea::plugin::detail_types as wit_dt;
use endpoints_bindings::exports::openidea::plugin::endpoints_provider as wit_endpoints;
use file_actions_bindings::exports::openidea::plugin::file_actions as wit_fa;
use hover_bindings::exports::openidea::plugin::hover_provider as wit_hover;
use indexing_bindings::exports::openidea::plugin::document_indexer as wit_index;
use inlay_bindings::exports::openidea::plugin::inlay_hints_provider as wit_inlay;
use providers_bindings::exports::openidea::plugin::providers as wit_prov;
use semantic_bindings::exports::openidea::plugin::semantic_tokens_provider as wit_sem;
use syntax_bindings::exports::openidea::plugin::syntax_provider as wit_syntax;
use syntax_decoration_bindings::exports::openidea::plugin::syntax_decorations_provider as wit_syn;
use views_bindings::exports::openidea::plugin::view_provider as wit_view;
use views_bindings::openidea::plugin::view_types as wit_vt;

/// The API version of the world above, `major.minor` of [`host_api`].
pub const API_VERSION: &str = "1.28";
pub(crate) const MAX_TEXT: usize = 1 << 20;
/// The most text, and the most PNG bytes, `ui.read-clipboard` returns.
pub const MAX_CLIPBOARD_BYTES: usize = 16 << 20;
pub(crate) const MAX_TITLE: usize = 256;
const STDERR_CAPACITY: usize = LOG_CAP;
/// Message of a call interrupted through [`Runtime::cancel_handle`].
pub const CANCELLED: &str = "was cancelled";

/// What plugin code may ask of the IDE, per plugin. Implemented by the host,
/// which routes notifications and status items to windows and edits to open
/// documents. Capabilities are already checked when these are called.
/// Where `settings.open` / `settings.open-permissions` take the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsTarget {
    /// The plugin's settings node, or the declared sub-page with this id.
    Page(Option<String>),
    /// Settings › Plugins with the plugin's permissions in view.
    Permissions,
}

pub trait HostApi: Send + Sync {
    /// Read only the schema of a connected project table; database.schema was checked.
    fn database_table_schema(
        &self,
        _root: &Path,
        _client: Option<&str>,
        _table: &crate::PluginDatabaseTableRef,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<crate::PluginDatabaseTableSchema, HostError> {
        Err(HostError::Invalid("Database schema access is unavailable on this host".into()))
    }
    /// Lists already-connected project sources; database.schema was checked (API 1.21).
    fn database_connected_sources(
        &self,
        _root: &Path,
        _client: Option<&str>,
    ) -> Result<Vec<crate::PluginConnectedDataSource>, HostError> {
        Err(HostError::Invalid("Database schema access is unavailable on this host".into()))
    }
    /// Lists schemas of an already-connected project source; database.schema was checked (API 1.21).
    fn database_list_schemas(
        &self,
        _root: &Path,
        _client: Option<&str>,
        _source_id: &str,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<Vec<String>, HostError> {
        Err(HostError::Invalid("Database schema access is unavailable on this host".into()))
    }
    /// Lists tables and views in a schema of a connected project source; database.schema was checked (API 1.21).
    fn database_list_tables(
        &self,
        _root: &Path,
        _client: Option<&str>,
        _source_id: &str,
        _schema: &str,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<Vec<crate::PluginDatabaseTableSummary>, HostError> {
        Err(HostError::Invalid("Database schema access is unavailable on this host".into()))
    }
    /// Executes SQL against an already-connected project source; database.query was checked (API 1.21).
    #[allow(clippy::too_many_arguments)]
    fn database_execute_query(
        &self,
        _root: &Path,
        _client: Option<&str>,
        _source_id: &str,
        _sql: &str,
        _max_rows: Option<u32>,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<crate::PluginDatabaseQueryResult, HostError> {
        Err(HostError::Invalid("Database query execution is unavailable on this host".into()))
    }
    /// Opens the IDE's native Query Console for `source_id` in the invoking window (API 1.21).
    fn database_open_console(
        &self,
        _root: &Path,
        _client: &str,
        _source_id: &str,
        _sql: Option<&str>,
        _schema: Option<&str>,
    ) -> Result<(), HostError> {
        Err(HostError::Invalid("Database console opening is unavailable on this host".into()))
    }
    /// Opens the IDE's native table data grid for `table` in the invoking window (API 1.21).
    fn database_open_table_data(
        &self,
        _root: &Path,
        _client: &str,
        _table: &crate::PluginDatabaseTableRef,
    ) -> Result<(), HostError> {
        Err(HostError::Invalid("Database table grid opening is unavailable on this host".into()))
    }
    /// Creates/replaces this plugin's non-secret project connection settings.
    fn database_upsert(&self, root: &Path, source: crate::PluginDataSource) -> Result<(), HostError>;
    /// Removes only an owned data source and its credentials.
    fn database_remove(&self, root: &Path, id: &str) -> Result<(), HostError>;
    /// Private ids of only this plugin's sources.
    fn database_sources(&self, root: &Path) -> Result<Vec<String>, HostError>;
    /// Writes a password to the Database credential store, without a read path.
    fn database_credential(&self, root: &Path, id: &str, password: String) -> Result<(), HostError>;
    /// Requests normal connection/introspection in the invoking project's window.
    fn database_connect(
        &self,
        root: &Path,
        client: &str,
        id: &str,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<(), HostError>;
    /// Sends `method` to the running language server named `server` of the project at
    /// `root`: a request (the result as JSON), or with `notify` a notification (`null`).
    /// `params` is JSON. Never starts a server.
    #[allow(clippy::too_many_arguments)]
    fn lsp_request(
        &self,
        root: &Path,
        server: &str,
        method: &str,
        params: Option<String>,
        notify: bool,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<String, HostError>;
    /// Calls `method` of `api`, which another plugin exposes, for the project at `root` (API 1.27).
    /// `invocation` is the running call's. `params` and the answer are JSON. Checks everything:
    /// that the plugin lists the API, that the user granted it, that the project is trusted.
    #[allow(clippy::too_many_arguments)]
    fn plugin_api_call(
        &self,
        _invocation: &Invocation,
        _root: &Path,
        api: &str,
        _method: &str,
        _params: Option<String>,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<String, HostError> {
        Err(HostError::NotFound(format!("{api} is not available")))
    }
    /// Read-only semantic definition query via running LSPs (`code.semantics`).
    fn lsp_definition(
        &self,
        _root: &Path,
        _path: &str,
        _at: ide_core::Pos,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<Vec<Location>, HostError> {
        Err(HostError::Invalid("Language server semantic queries are unavailable on this host".into()))
    }
    /// Read-only semantic type-definition query via running LSPs (`code.semantics`).
    fn lsp_type_definition(
        &self,
        _root: &Path,
        _path: &str,
        _at: ide_core::Pos,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<Vec<Location>, HostError> {
        Err(HostError::Invalid("Language server semantic queries are unavailable on this host".into()))
    }
    /// Read-only semantic implementations query via running LSPs (`code.semantics`).
    fn lsp_implementations(
        &self,
        _root: &Path,
        _path: &str,
        _at: ide_core::Pos,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<Vec<Location>, HostError> {
        Err(HostError::Invalid("Language server semantic queries are unavailable on this host".into()))
    }
    /// Read-only bounded references query via running LSPs (`code.semantics`).
    fn lsp_references(
        &self,
        _root: &Path,
        _path: &str,
        _at: ide_core::Pos,
        _limit: usize,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<Vec<Location>, HostError> {
        Err(HostError::Invalid("Language server semantic queries are unavailable on this host".into()))
    }
    /// Read-only hover/type signature Markdown via running LSPs (`code.semantics`).
    fn lsp_hover_info(
        &self,
        _root: &Path,
        _path: &str,
        _at: ide_core::Pos,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<Option<String>, HostError> {
        Err(HostError::Invalid("Language server semantic queries are unavailable on this host".into()))
    }
    /// Read-only document outline symbols via running LSPs (`code.semantics`).
    fn lsp_document_symbols(
        &self,
        _root: &Path,
        _path: &str,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<Vec<SymbolInfo>, HostError> {
        Err(HostError::Invalid("Language server semantic queries are unavailable on this host".into()))
    }
    /// The flat dependency graph of the Maven / Gradle builds of the project at `root`
    /// (of the module `module` only, when given), as the IDE last resolved it; never runs
    /// a build tool.
    fn build_dependencies(&self, root: &Path, module: Option<&str>) -> Result<Vec<crate::DependencyNode>, HostError>;
    /// Installed SDKs / toolchains relevant to `root`, optionally narrowed by `kind` (API 1.21).
    fn build_sdks(&self, root: &Path, kind: Option<&str>) -> Result<Vec<crate::SdkInfo>, HostError>;
    /// Project Structure › Artifacts definitions of `root` (API 1.21).
    fn build_artifacts(&self, root: &Path) -> Result<Vec<crate::ArtifactInfo>, HostError>;
    /// Replaces the plugin's Project Structure contribution for `root` and applies it (API 1.24).
    fn set_project_structure(&self, _root: &Path, _structure: crate::StructureContribution) -> Result<(), HostError> {
        Err(HostError::Failed("Project Structure contributions are unavailable on this host".into()))
    }
    /// Replaces the plugin's script libraries for `root` and applies them (API 1.26).
    fn set_script_libraries(&self, _root: &Path, _libraries: crate::ScriptLibraries) -> Result<(), HostError> {
        Err(HostError::Failed("Script libraries are unavailable on this host".into()))
    }
    /// Maven modules of `root`, from POMs and last sync (API 1.23).
    fn build_maven_projects(&self, _root: &Path) -> Result<Vec<crate::MavenProjectInfo>, HostError> {
        Err(HostError::Failed("Maven project inspection is unavailable on this host".into()))
    }
    /// Full Maven dependency tree for `pom` under `root` (API 1.23).
    fn build_maven_dependencies(&self, _root: &Path, _pom: &str) -> Result<Vec<crate::MavenDependencyNode>, HostError> {
        Err(HostError::Failed("Maven dependency inspection is unavailable on this host".into()))
    }
    /// Triggers a Maven reload/sync in the invoking window (API 1.23).
    fn build_reload_maven(
        &self,
        _client: &str,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<(), HostError> {
        Err(HostError::Failed("Maven reload is unavailable on this host".into()))
    }
    /// Runs, debugs, or saves a Maven goal configuration in the invoking window (API 1.23).
    fn build_run_maven(
        &self,
        _client: &str,
        _request: crate::MavenRunRequest,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<(), HostError> {
        Err(HostError::Failed("Maven execution is unavailable on this host".into()))
    }
    /// The plugin's runtime visibility changed.
    fn mcp_tools_changed(&self);
    /// Stdio argv only; no URL or bearer token.
    fn mcp_stdio_command(&self, client: &str) -> Option<Vec<String>>;
    /// What other plugins contributed to `point`, as (plugin id, JSON). Only the
    /// plugin that declares the point may read it.
    fn extension_contributions(&self, point: &str) -> Result<Vec<(String, String)>, HostError>;

    /// Registers a project-scoped wrapper after validating its process grant and pin.
    fn register_run_target(
        &self,
        root: &Path,
        target: crate::PluginRunTarget,
        generation: Option<u64>,
    ) -> Result<(), HostError>;
    /// Withdraws this plugin's target, preserving the user's remembered prompt answer.
    fn unregister_run_target(&self, root: &Path, id: &str);

    /// Starts one of this plugin's configurations in a window.
    fn start_run(
        &self,
        client: &str,
        config: &str,
        args: Vec<String>,
        options: crate::PluginRunStartOptions,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<String, HostError>;
    /// Stops an active run started from one of this plugin's configurations (API 1.21).
    fn stop_run(
        &self,
        _client: &str,
        _id: &str,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<(), HostError> {
        Err(HostError::NotFound("run configuration unavailable".into()))
    }
    /// Creates or updates a saved run configuration of one of this plugin's own types (API 1.21).
    fn upsert_run_configuration(
        &self,
        _client: &str,
        _draft: crate::RunConfigDraft,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<String, HostError> {
        Err(HostError::NotFound("run configuration unavailable".into()))
    }
    /// Opens the Run/Debug Configurations dialog, optionally selecting `config_id` (API 1.21).
    fn open_edit_configurations(
        &self,
        _client: &str,
        _config_id: Option<String>,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<(), HostError> {
        Err(HostError::NotFound("run configuration unavailable".into()))
    }
    /// Schedules an asynchronous refresh of this plugin's dynamic run configurations (API 1.24).
    fn refresh_run_configurations(
        &self,
        _client: Option<&str>,
        _explicit_root: Option<&Path>,
        _invocation_root: Option<&Path>,
    ) -> Result<(), HostError> {
        Err(HostError::NotFound("run configuration unavailable".into()))
    }
    /// Opens/reuses a keyed terminal, retained across idle instance reclamation; `cwd`
    /// (API 1.18) is a directory relative to the window's project root.
    #[allow(clippy::too_many_arguments)]
    fn open_terminal_session(
        &self,
        client: &str,
        key: String,
        title: String,
        cmd: ProcessCommand,
        cwd: Option<String>,
        cancel: &CancellationToken,
        timeout: Duration,
        review: Option<&crate::ProcessReview<'_>>,
    ) -> Result<String, HostError>;
    /// Writes only to an owned, live terminal.
    fn write_terminal(
        &self,
        client: &str,
        key: &str,
        text: String,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<(), HostError>;
    /// Opens a content tab through the shared editor implementation.
    fn open_content_tab(
        &self,
        client: &str,
        tab: crate::ContentTab,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<(), HostError>;
    /// Register the session before presenting it as an activation reply or a standalone event.
    /// A `standalone` review of a key, path and diff already open in `client` gets its session back.
    fn register_diff_review(
        &self,
        client: &str,
        diff: &crate::FileDiff,
        key: String,
        path: &str,
        review: &crate::DiffReview,
        standalone: bool,
    ) -> Result<String, HostError>;
    fn show_diff_review(
        &self,
        client: &str,
        session: String,
        diff: crate::FileDiff,
        path: String,
        review: crate::DiffReview,
        at: Option<crate::DiffPosition>,
    );
    fn close_diff_review(&self, client: &str, session: &str);
    fn reply_diff_review(
        &self,
        client: &str,
        request: &str,
        reply: Result<crate::DiffReview, String>,
    ) -> Result<(), HostError>;
    /// Opens a diff of two texts in the invoking window; a `None` side doesn't exist. `at`
    /// scrolls it to a line.
    fn open_diff(
        &self,
        client: &str,
        diff: crate::FileDiff,
        file_name: Option<String>,
        at: Option<crate::DiffPosition>,
    ) -> Result<(), HostError>;
    /// Opens the native comparison of two commits in the invoking window.
    fn open_revision_comparison(
        &self,
        _invocation: &Invocation,
        _comparison: crate::RevisionComparison,
        _cancel: &CancellationToken,
        _timeout: Duration,
    ) -> Result<(), HostError> {
        Err(HostError::NotFound("revision comparison is unavailable on this host".into()))
    }
    /// Answers a content action in the invoking window.
    fn reply_content_tab(&self, client: &str, request: &str, reply: crate::ContentTabReply) -> Result<(), HostError>;
    /// The invoking window's editors.
    fn open_editors(&self, client: &str) -> Result<Vec<crate::OpenEditor>, HostError>;
    /// Opens a validated file and optionally selects a range; `as_text` skips custom editors.
    fn editor_open(
        &self,
        client: &str,
        path: &Path,
        selection: Option<ide_core::Range>,
        as_text: bool,
    ) -> Result<(), HostError>;
    /// Changes the selections, or reveals a range, only in an editor of this window.
    fn editor_ranges(
        &self,
        client: &str,
        path: &Path,
        ranges: Vec<ide_core::Range>,
        reveal: bool,
    ) -> Result<(), HostError>;
    /// Find in Files with the project's document overlay.
    fn search_text(
        &self,
        client: Option<&str>,
        root: &Path,
        query: crate::TextQuery,
        limit: u32,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<crate::TextSearch, HostError>;
    /// Window-reported Problems view snapshot.
    fn problems(&self, client: &str, path: Option<&Path>) -> Result<Vec<crate::FileProblems>, HostError>;
    /// Replace or clear an editor decoration set.
    fn decorations(&self, path: Option<&Path>, set: &str, items: Vec<crate::Decoration>) -> Result<(), HostError>;
    /// Replace a file notice, or clear it on one or all files.
    fn editor_notice(
        &self,
        path: Option<&Path>,
        id: &str,
        notice: Option<crate::EditorNotice>,
    ) -> Result<(), HostError>;
    /// Replace or clear a tree decoration set.
    fn file_decorations(
        &self,
        path: Option<&Path>,
        set: &str,
        item: Option<crate::FileDecoration>,
    ) -> Result<(), HostError>;
    /// Replace all `(path, icon)` entries of a tree decoration set at once (API 1.8).
    fn file_icon_decorations(&self, set: &str, items: Vec<(PathBuf, String)>) -> Result<(), HostError>;
    /// Fork a recorded native agent session into a new task in the invoking
    /// window's project, returning the new task id (API 1.18).
    fn fork_agent_session(&self, client: &str, agent: &str, session_id: &str, cwd: &Path) -> Result<String, HostError>;
    /// Start a new agent task in the invoking window's project, unsent, and open it in
    /// the Agents window for the user to review and send (API 1.21). `fork` (session id,
    /// cwd) continues a recorded native session exactly like `fork_agent_session`.
    fn start_agent_task(
        &self,
        client: &str,
        provider: &str,
        prompt: &str,
        fork: Option<(&str, &Path)>,
    ) -> Result<String, HostError>;
    /// Latest usage-limit windows reported by `provider` for the configured account (API 1.24).
    fn agent_usage_limits(
        &self,
        _client: Option<&str>,
        _provider: &str,
    ) -> Result<Vec<crate::AgentUsageLimit>, HostError> {
        Ok(Vec::new())
    }
    /// Trusted repository history.
    fn vcs_log(
        &self,
        root: &Path,
        path: Option<&str>,
        limit: u32,
        cancel: &CancellationToken,
    ) -> Result<Vec<crate::CommitInfo>, HostError>;
    /// Trusted repository attribution, including unsaved documents.
    fn vcs_blame(&self, client: Option<&str>, root: &Path, path: &str) -> Result<Vec<crate::BlameLine>, HostError>;
    /// Trusted repository working-tree patch, bounded to 4 MiB.
    fn vcs_diff(
        &self,
        root: &Path,
        path: Option<&str>,
        against: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, HostError>;

    /// Shows a notification; `actions` name commands the plugin declares.
    fn notify(
        &self,
        client: Option<&str>,
        level: NotificationLevel,
        title: String,
        body: String,
        actions: Vec<crate::NotificationAction>,
    ) -> Result<(), HostError>;
    /// [`HostApi::notify`] in the most recently focused window of the open project at
    /// `root`; not-found (and nothing shown) once it has closed.
    fn notify_project(
        &self,
        root: &Path,
        level: NotificationLevel,
        title: String,
        body: String,
        actions: Vec<crate::NotificationAction>,
    ) -> Result<(), HostError>;
    fn copy_to_clipboard(&self, client: Option<&str>, text: String) -> Result<(), HostError>;
    /// The clipboard of the machine `client`'s window runs on, as that window reads it;
    /// waits for the window until `cancel` fires.
    fn read_clipboard(&self, client: &str, cancel: &CancellationToken) -> Result<crate::ClipboardContent, HostError>;
    fn open_url(&self, client: Option<&str>, url: String) -> Result<(), HostError>;
    fn open_project(&self, client: Option<&str>, path: String, new_window: bool) -> Result<(), HostError>;
    /// Shows `prompt` in `client`'s window and waits for the answer until the
    /// user gives one or `cancel` fires: the chosen keys (`QuickPick`), the
    /// text (`Input`, one element), the pressed DOM key (`ReadKey`, one element)
    /// or any value (`Confirm`: OK, `Message`); `None` when dismissed.
    fn ask(
        &self,
        client: Option<&str>,
        prompt: Prompt,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<String>>, HostError>;
    fn open_picker(
        &self,
        client: Option<&str>,
        title: String,
        items: Vec<crate::PickItem>,
        multiple: bool,
        cancel: CancellationToken,
    ) -> Result<Box<dyn crate::PickerSession>, HostError>;
    /// Brings the plugin's declared view to the front in `client`'s window.
    /// When `allow_dialogs` is `false` (non-interactive MCP presentation), only declared
    /// tool-window views are allowed.
    fn reveal_view(&self, client: Option<&str>, view: &str, allow_dialogs: bool) -> Result<(), HostError>;
    /// Sets (`Some`) or clears (`None`) the stripe badge of the plugin's declared view in `client`'s window (API 1.21).
    fn set_view_badge(&self, client: Option<&str>, view: &str, badge: Option<String>) -> Result<(), HostError>;
    /// Opens Settings in `client`'s window at one of the plugin's own pages
    /// (`settings.open`, `settings.open-permissions`).
    fn open_settings(&self, client: Option<&str>, target: SettingsTarget) -> Result<(), HostError>;
    /// Whether this stable id is a command declared by this plugin.
    fn owns_command(&self, id: &str) -> bool;
    /// Executes a stable command in the invoking window and waits for its result.
    fn execute_command(
        &self,
        invocation: &Invocation,
        id: &str,
        arg: Option<String>,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<Option<String>, HostError>;
    /// Appends text, or clears (`None`), in a plugin-owned output channel.
    fn output_write(&self, channel: &str, text: Option<&str>) -> Result<(), HostError>;
    /// Reveals an output channel in the invoking window.
    fn output_reveal(&self, client: &str, channel: &str) -> Result<(), HostError>;
    /// Checks manifest minimum API requirements for new declarations or subscriptions.
    fn require_api(&self, what: &str, minor: u64) -> Result<(), HostError>;
    /// Sets (`Some`) or removes the plugin's status bar item `id`.
    fn status_item(&self, id: &str, item: Option<StatusItem>);
    /// Checks a status item menu before it is set: its actions name commands the plugin declares.
    fn check_status_menu(&self, menu: &[crate::StatusMenuEntry]) -> Result<(), HostError>;
    /// Sets or removes the status override in the invoking window.
    fn window_status_item(&self, client: &str, id: &str, item: Option<StatusItem>) -> Result<(), HostError>;
    /// Replaces the plugin's console highlight rules (API 1.12); empty removes them.
    fn console_rules(&self, rules: Vec<crate::ConsoleRule>) -> Result<(), HostError>;
    /// Replaces the plugin's clickable console link rules (API 1.21); empty removes them.
    fn console_links(&self, _rules: Vec<ConsoleLinkRule>) -> Result<(), HostError> {
        Err(HostError::Invalid("Console link rules are unavailable on this host".into()))
    }
    /// Sets (`Some`, validated JSON text) or removes the plugin's context key,
    /// for window `client` (every window if `None`).
    fn set_context(&self, client: Option<&str>, key: &str, value: Option<String>) -> Result<(), HostError>;
    /// Roots of the open projects.
    fn projects(&self) -> Vec<std::path::PathBuf>;
    /// Roots of the workspace members attached to the project at `root` (a
    /// project window group's folders, as the editor and LSP resolve them).
    /// Empty for a plain project.
    fn member_roots(&self, root: &Path) -> Vec<std::path::PathBuf>;
    /// The most specific open project containing a document (including a new file).
    fn project_of(&self, path: &Path) -> Option<std::path::PathBuf> {
        crate::sandbox::innermost_root(self.projects(), path)
    }

    /// Searches the current in-memory index of an open project.
    fn symbols(
        &self,
        root: &Path,
        query: &str,
        limit: usize,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Vec<crate::SymbolInfo>, HostError>;
    /// Unsaved text of an open editor's file.
    fn buffer_text(&self, path: &Path) -> Option<String>;
    /// Version and text of the open document at `path`.
    fn document(&self, path: &Path) -> Option<(u64, String)>;
    /// Ask visible editors for this plugin's line markers again.
    fn refresh_line_markers(&self, root: &Path, path: Option<&Path>) -> Result<(), HostError>;
    /// Invalidate this plugin's cached editor tab titles.
    fn refresh_tab_titles(&self, root: &Path, path: Option<&Path>) -> Result<(), HostError>;
    /// Ask visible editors for this plugin's inlay hints again (API 1.27).
    fn refresh_inlay_hints(&self, root: &Path, path: Option<&Path>) -> Result<(), HostError>;
    /// Applies edits to the open document at `path` if it is still at `version`.
    fn apply_edits(
        &self,
        client: Option<&str>,
        path: &Path,
        version: u64,
        edits: Vec<ide_core::TextEdit>,
    ) -> Result<u64, HostError>;
    fn storage_get(&self, key: &str) -> Result<Option<String>, HostError>;
    /// Sets, or (`None`) deletes.
    fn storage_set(&self, key: &str, value: Option<String>) -> Result<(), HostError>;
    fn storage_keys(&self, prefix: &str) -> Result<Vec<String>, HostError>;
    fn vcs_status(&self, root: &Path) -> Result<Option<RepositoryStatus>, HostError>;
    fn vcs_remotes(&self, root: &Path) -> Result<Vec<(String, String)>, HostError>;
    fn vcs_roots(&self, root: &Path) -> Result<Vec<String>, HostError>;
    fn vcs_repository_at(&self, root: &Path, path: &str) -> Result<Option<crate::RepositoryInfo>, HostError>;
    fn vcs_fetch(&self, root: &Path, cancel: &CancellationToken) -> Result<(), HostError>;
    /// Marks conflicted `path` (resolved inside the project) resolved and tells `client`'s
    /// window, or every window, to refresh its conflicts (API 1.26).
    fn vcs_mark_resolved(&self, client: Option<&str>, root: &Path, path: &Path) -> Result<(), HostError>;
    /// The commit being prepared in `client`'s window (`None`: no repository),
    /// waiting for the window until `cancel` fires.
    fn pending_commit(
        &self,
        client: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<CommitDraft>, HostError>;
    /// Replaces the commit message of `client`'s window if its draft is still at
    /// `revision` (else [`HostError::Stale`]).
    fn set_commit_message(&self, client: Option<&str>, revision: u64, message: String) -> Result<(), HostError>;
    /// Subscribes to (or unsubscribes from) a kind of workbench event.
    /// Project files matching `glob` (root-relative), at most `limit`.
    /// Stops cooperatively on `cancel` or once `deadline` passes.
    fn find_files(
        &self,
        root: &Path,
        glob: &str,
        limit: usize,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Vec<String>, HostError>;
    /// Replaces the plugin's diagnostics for `path`.
    fn publish_diagnostics(&self, path: &Path, items: Vec<ide_core::Diagnostic>) -> Result<(), HostError>;
    /// Performs `request` (its host is granted), filling in secret placeholders.
    fn fetch(&self, request: HttpRequest, cancel: &CancellationToken) -> Result<HttpResponse, HostError>;
    /// As [`HostApi::fetch`], returning once the headers arrive (`request.timeout`
    /// bounds only that wait); the body is read with [`HostApi::http_stream_read`].
    fn fetch_stream(&self, request: HttpRequest, cancel: &CancellationToken) -> Result<HttpStreamHead, HostError>;
    /// The next body bytes of an owned stream, at most `max`: empty and not done
    /// when nothing arrived within `timeout`; `true` once the body has ended.
    fn http_stream_read(
        &self,
        id: u64,
        max: usize,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<(Vec<u8>, bool), HostError>;
    /// Closes an owned stream, including when its resource is dropped.
    fn http_stream_close(&self, id: u64);
    /// Starts `request` (its host is granted) without waiting for it (API 1.26) and
    /// returns its id; `request.timeout` bounds the whole request. Once it finishes,
    /// the plugin's timer `timer` (if any) fires in window `client`.
    fn fetch_start(&self, request: HttpRequest, client: Option<&str>, timer: Option<String>) -> Result<u64, HostError>;
    /// `None` while request `id` is in flight; then its outcome, once, which frees it.
    fn fetch_poll(&self, id: u64) -> Result<Option<Result<HttpResponse, HostError>>, HostError>;
    /// Cancels request `id` and frees it, including when its resource is dropped.
    fn fetch_cancel(&self, id: u64);

    fn websocket_connect(
        &self,
        root: &Path,
        request: crate::WebSocketRequest,
        timeout: Duration,
    ) -> Result<u64, HostError>;
    fn websocket_send(&self, connection: u64, bytes: Vec<u8>) -> Result<(), HostError>;
    fn websocket_send_text(&self, connection: u64, text: String) -> Result<(), HostError>;
    fn websocket_drain(&self, connection: u64, limit: usize) -> Result<crate::WebSocketBatch, HostError>;
    fn websocket_close(&self, connection: u64);
    /// The `net:ask` answer for a request to HTTPS host `host` of this plugin
    /// (`subject`): `Some(true)` allowed and remembered (a host the user
    /// already allowed connects without asking again, also in the background),
    /// `Some(false)` allowed for this request only, `None` refused — also when
    /// nobody could be asked (`client` is `None` outside commands and native view actions).
    fn net_ask(
        &self,
        subject: &ide_extension::ledger::Subject,
        client: Option<&str>,
        host: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<bool>, HostError>;
    fn secret_is_set(&self, name: &str) -> bool;

    /// Stores or deletes a secret declared by this plugin; never returns its value.
    fn secret_set(&self, name: &str, value: Option<&str>) -> Result<(), HostError>;
    /// Creates a desktop loopback listener and returns its handle and redirect URI.
    fn begin_loopback(&self, client: &str, path: &str) -> Result<(u64, String), HostError>;
    /// Creates a desktop loopback listener on an explicit unprivileged port (`1024..=65535`, or `0` for ephemeral; API 1.23).
    fn begin_loopback_port(&self, client: &str, path: &str, port: u16) -> Result<(u64, String), HostError>;
    /// Awaits a browser redirect, excluded from the caller's execution budget.
    fn wait_loopback(
        &self,
        client: &str,
        id: u64,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, HostError>;
    /// Releases a desktop listener when its resource or plugin stops.
    fn close_loopback(&self, id: u64);
    /// Connects to an approved host-local socket; owned by this plugin instance.
    fn ipc_connect(&self, name: &str, cancel: &CancellationToken, timeout: Duration) -> Result<u64, HostError>;
    /// Writes to an owned IPC connection.
    fn ipc_write(
        &self,
        id: u64,
        bytes: Vec<u8>,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<(), HostError>;
    /// Reads from an owned IPC connection, empty on timeout or EOF.
    fn ipc_read(
        &self,
        id: u64,
        max: usize,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, HostError>;
    /// Closes an owned IPC connection, including when its resource is dropped.
    fn ipc_close(&self, id: u64);
    /// Checks the effective executable without starting it or disclosing its path.
    fn program_state(
        &self,
        subject: &ide_extension::ledger::Subject,
        program: &str,
        root: Option<&Path>,
    ) -> Result<crate::ProgramState, HostError>;
    /// Asks the invoking window to confirm a previously missing executable.
    fn approve_program(
        &self,
        subject: &ide_extension::ledger::Subject,
        program: &str,
        client: &str,
        cancel: &CancellationToken,
    ) -> Result<(), HostError>;

    /// Runs the approved file of `process:<program>` with `cmd.env` added to
    /// the inherited environment, and waits.
    fn run_process(
        &self,
        cmd: ProcessCommand,
        cwd: Option<&Path>,
        stdin: Option<String>,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<ProcessOutput, HostError>;
    /// Runs `cmd` with configurable capture options (API 1.15).
    #[allow(clippy::too_many_arguments)]
    fn run_process_with_options(
        &self,
        cmd: ProcessCommand,
        cwd: Option<&Path>,
        stdin: Option<String>,
        cancel: &CancellationToken,
        timeout: Duration,
        options: Option<crate::types::ProcessOptions>,
        review: Option<&crate::ProcessReview<'_>>,
    ) -> Result<ProcessOutput, HostError>;
    /// Delivers every event of `kind`, dropping its path filter.
    fn subscribe(&self, kind: EventKind);
    /// Delivers `kind` (`file-opened`, `file-saved`, `files-changed`) only for matching paths.
    fn subscribe_paths(&self, kind: &str, globs: Vec<String>) -> Result<(), HostError> {
        self.subscribe_paths_with_options(kind, globs, None)
    }
    /// Delivers `kind` with optional debounce window in milliseconds (API 1.18).
    fn subscribe_paths_with_options(
        &self,
        kind: &str,
        globs: Vec<String>,
        debounce_ms: Option<u32>,
    ) -> Result<(), HostError>;
    /// Monotonically increasing project generation (API 1.18).
    fn project_generation(&self, root: &Path) -> Result<u64, HostError>;
    /// Replaces what this plugin watches outside `project` for the window `client`
    /// (API 1.18): `paths` are real paths an `fs.read` grant covers, already checked.
    /// Empty stops watching.
    fn watch_paths(&self, _client: &str, _project: &Path, _paths: Vec<PathBuf>) -> Result<(), HostError> {
        Err(HostError::Failed("watching paths is unavailable here".into()))
    }
    fn unsubscribe(&self, kind: &str);
    /// Wakes this plugin with a `timer` event `id` after `after`, in window `client`
    /// (API 1.21); replaces a pending timer with the same id. `id` and `after` are checked.
    fn schedule(&self, _client: Option<&str>, _id: &str, _after: std::time::Duration) -> Result<(), HostError> {
        Err(HostError::Failed("timers are unavailable here".into()))
    }
    /// Cancels this plugin's pending timer `id`, if any (API 1.21).
    fn cancel_schedule(&self, _id: &str) {}
    /// Starts `cmd` and returns the handle to it without waiting.
    fn start_process(&self, cmd: ProcessCommand, cwd: Option<&Path>, client: Option<&str>) -> Result<u64, HostError>;
    /// Starts `cmd` with streaming options (API 1.15).
    fn start_process_stream(
        &self,
        cmd: ProcessCommand,
        cwd: Option<&Path>,
        client: Option<&str>,
        options: Option<crate::types::ProcessOptions>,
        review: Option<&crate::ProcessReview<'_>>,
    ) -> Result<u64, HostError>;
    /// What process `id` printed since the last call, each stream at most
    /// `max` bytes (the rest waits for the next call), and its status once it
    /// ended.
    fn poll_process(&self, id: u64, max: usize) -> Result<ProcessChunk, HostError>;
    /// Writes `text` to the stdin of process `id`.
    fn write_process(
        &self,
        id: u64,
        text: &str,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<(), HostError>;
    /// Closes the stdin of process `id`.
    fn close_process_stdin(&self, id: u64) -> Result<(), HostError>;
    /// Ends process `id`; not an error if it already ended.
    fn kill_process(&self, id: u64) -> Result<(), HostError>;
    /// Forgets the handle and ends its process if it still runs.
    fn release_process(&self, id: u64);
    /// Waits up to `timeout` for process `id` to end (`ZERO` only checks) and
    /// returns what it printed meanwhile with its status once it ended.
    fn wait_process(
        &self,
        id: u64,
        max: usize,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<ProcessChunk, HostError>;
    /// Starts a progress indicator; cancelling it from the UI cancels `cancel`.
    fn task_begin(&self, client: Option<&str>, title: String, cancellable: bool, cancel: CancellationToken) -> u64;
    fn task_begin_detached(&self, client: &str, key: String, title: String) -> Result<u64, HostError>;
    fn task_report(&self, id: u64, done: u32, total: Option<u32>, message: Option<String>);
    /// None when the task has ended, e.g. its window closed.
    fn task_cancelled(&self, id: u64) -> Option<bool>;
    fn task_end(&self, id: u64);
    /// The plugin's view (or custom editors) `view` must be rendered again.
    fn refresh_view(&self, view: &str);
    fn refresh_project_view(
        &self,
        client: Option<&str>,
        root: Option<&Path>,
        view: &str,
        directory: Option<String>,
    ) -> Result<(), HostError>;
    fn select_in_project_view(&self, client: &str, view: &str, path: String, focus: bool) -> Result<(), HostError>;
    /// A message for the script of the `html` body of `view`, delivered to
    /// `client`'s window (a broadcast without one).
    fn post_view_message(&self, client: Option<&str>, view: &str, message: String) -> Result<(), HostError>;
    /// Opens a terminal in `client`'s window running the approved file of
    /// `process:<program>` in `cwd`.
    fn open_terminal(
        &self,
        client: Option<&str>,
        title: String,
        program: &str,
        args: Vec<String>,
        cwd: Option<&Path>,
        review: Option<&crate::ProcessReview<'_>>,
    ) -> Result<(), HostError>;
    fn open_location(&self, client: Option<&str>, path: &Path, line: u32, column: u32) -> Result<(), HostError>;
    /// Opens a log tab `key` in `client`'s window following `log` (already
    /// checked against the plugin's grants and limits).
    fn open_log_tab(
        &self,
        client: &str,
        key: String,
        title: String,
        log: ServiceLog,
        review: Option<&crate::ProcessReview<'_>>,
    ) -> Result<(), HostError>;
    /// The IDE's UI language as a BCP 47 tag.
    fn locale(&self) -> String;
    /// The active window theme's light/dark appearance (API 1.26).
    fn appearance(&self) -> crate::Appearance;
    /// HTTP Client environment selected in `client`'s window for `path`, or selected there last.
    fn http_environment(&self, _client: Option<&str>, _path: Option<&str>) -> Option<String> {
        None
    }
    /// Sets the active HTTP Client environment in `client`'s window for `path` (or active `.http` editor).
    fn set_http_environment(
        &self,
        _client: Option<&str>,
        _path: Option<&str>,
        _environment: Option<&str>,
    ) -> Result<(), HostError> {
        Ok(())
    }
    /// A setting of the plugin as JSON (project over global over the schema default).
    fn setting(&self, root: Option<&Path>, key: &str) -> Option<String>;
    /// Reads and decodes a text file outside the project, whose real path an
    /// `fs.read` grant already covers: the unsaved buffer wins, then the disk.
    /// `max` bounds the bytes read.
    fn read_text_file(&self, real: &Path, max: usize) -> Result<String, HostError>;
    /// The plugin's private directory, independent of the current invocation.
    fn plugin_dir(&self) -> Result<PathBuf, HostError>;
    /// The plugin's install / package directory (read-only for the guest).
    fn install_dir(&self) -> Result<PathBuf, HostError>;
    /// Checks dirty buffers, project trust and path substitution. Returns true
    /// for the plugin's private directory, where output must stay owner-only.
    fn check_file_write(&self, real: &Path) -> Result<bool, HostError>;
    /// Replaces the text of a file whose real path the caller already checked:
    /// in one step, keeping its encoding and BOM (a new file is UTF-8). Refused
    /// while an editor holds unsaved changes for it.
    fn write_text_file(&self, real: &Path, text: &str) -> Result<(), HostError>;
    /// Replaces the bytes of a file whose real path the caller already checked,
    /// in one step. Refused while an editor holds unsaved changes for it.
    fn write_bytes_file(&self, real: &Path, bytes: &[u8]) -> Result<(), HostError>;
}

/// Interrupts the running call: the epoch callback traps on `flag`, host
/// operations (a fetch) watch `token`. Reset when a call starts.
#[derive(Default)]
pub struct CallCancel {
    flag: AtomicBool,
    token: Mutex<CancellationToken>,
    /// Unlike call cancellation, shutdown applies to queued calls and `deactivate` too.
    writes_stopped: AtomicBool,
}

impl CallCancel {
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
        self.token.lock().cancel();
    }

    /// Cooperative cancellation: host operations (`net`, `process`, fetch)
    /// return `cancelled` and tasks report it; the guest keeps its instance.
    pub fn cancel_soft(&self) {
        self.token.lock().cancel();
    }

    pub(crate) fn stop_writes(&self) {
        self.writes_stopped.store(true, Ordering::Release);
    }

    pub(crate) fn writes_stopped(&self) -> bool {
        self.writes_stopped.load(Ordering::Acquire)
    }

    pub(crate) fn token(&self) -> CancellationToken {
        self.token.lock().clone()
    }

    pub(crate) fn is_set(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    fn reset(&self) {
        self.flag.store(false, Ordering::Release);
        *self.token.lock() = CancellationToken::new();
    }
}

/// The actor starts this clock when it queues a job. A soft limit only
/// discards late answers, while a bounded call also stops the running job.
#[derive(Clone, Copy)]
pub(crate) enum CallerDeadline {
    None,
    Soft(Instant),
    Bounded(Instant),
}

impl CallerDeadline {
    pub(crate) fn answer_by(self) -> Option<Instant> {
        match self {
            Self::None => None,
            Self::Soft(t) | Self::Bounded(t) => Some(t),
        }
    }
}

/// A lookup counts against the call's budget up to this long. The rest is the host's own delay.
const PROMPT_LOOKUP: Duration = Duration::from_millis(20);
/// Most time one call gets back for stalled lookups.
const MAX_HOST_STALL: Duration = Duration::from_secs(5);

pub struct StoreData {
    pub(crate) caller_deadline: CallerDeadline,
    /// The running call is interrupted at the next epoch tick past this.
    pub(crate) deadline: Instant,
    /// Wall-clock limit of the running call (for the message).
    pub(crate) timeout: Duration,
    pub(crate) call_started: Instant,
    pub(crate) cancel: Arc<CallCancel>,
    pub(crate) limits: Limits,
    wasi: WasiCtx,
    pub(crate) table: ResourceTable,
    limiter: PluginLimiter,
    stderr: PluginStderr,
    pub(crate) plugin_id: String,
    pub(crate) granted: Vec<Capability>,
    /// The plugin is answering another one (`api-provider`): `granted` is cut down to what
    /// the called API uses.
    pub(crate) answering: bool,
    pub(crate) subject: ide_extension::ledger::Subject,
    pub(crate) host: Arc<dyn HostApi>,
    review_activation: Option<review::Activation>,
    pub(crate) invocation: Invocation,
    /// The running call is a command or an event.
    pub(crate) interactive: bool,
    pub(crate) picker: Option<Box<dyn crate::PickerSession>>,
    pub(crate) save_choice: Option<crate::write_session::SaveChoice>,
    pub(crate) lookup_cancel: Option<CancellationToken>,
    /// Non-modal UI presentation is permitted (commands, events, or MCP tool calls with an open window).
    pub(crate) can_present: bool,
    /// The running call is an MCP tool invocation.
    pub(crate) in_mcp_call: bool,
    /// The host asks which MCP tools are listed: a change reported meanwhile would ask again without end.
    pub(crate) checking_visibility: bool,
    /// The user ran it: a command, or a view action other than a web view message.
    /// Gates what must not happen unattended (`net:ask` prompts, reading the clipboard).
    pub(crate) user_invoked: bool,
    /// Editor window for pick, pick-many, input, confirm and message during action resolution.
    pub(crate) action_prompt_client: Option<String>,
    /// Call-scoped tasks only. Detached handles own their lifetime.
    pub(crate) open_tasks: Vec<u64>,
    pub(crate) last_report: Option<Instant>,
    /// One-shot unwind window after a blocking host I/O call times out.
    pub(crate) host_io_grace_used: bool,
    /// How much longer the running call may take because of stalled lookups.
    pub(crate) stall_allowance: Duration,
    /// Currently inside a `run-configurations` / `launch-configurations` / `execution-configurations` export call.
    pub(crate) in_run_configurations: bool,
    /// Fuel budget active for the running call (scales when a background task begins).
    pub(crate) active_fuel: u64,
}

impl WasiView for StoreData {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

impl StoreData {
    /// New guest stderr output since the last call (panic messages, eprintln!).
    fn drain_stderr(&mut self) -> DrainedStderr {
        self.stderr.drain()
    }

    /// Runs a lookup the host answers from memory or a single local file. When the machine is too
    /// busy to answer promptly, the call gets the time it waited back: the plugin did nothing
    /// wrong, and its instance would be dropped for it.
    pub(crate) fn lookup<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let started = Instant::now();
        let out = f(self);
        let stalled = started.elapsed().saturating_sub(PROMPT_LOOKUP).min(self.stall_allowance);
        self.stall_allowance -= stalled;
        self.deadline += stalled;
        out
    }
}

pub(crate) fn clip(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

/// A call failed: either the plugin returned an error (it stays usable) or it
/// trapped / ran out of budget (the instance is poisoned and must be dropped).
#[derive(Debug)]
pub enum CallError {
    /// The plugin returned an error.
    Guest(GuestError),
    /// The instance trapped (panic, fuel, memory, timeout) and is unusable.
    Trap(String),
}

impl CallError {
    fn missing_export(interface: &str) -> Self {
        Self::Guest(GuestError::Failed(format!("the plugin does not export {interface}")))
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Guest(e) => e.fmt(f),
            Self::Trap(e) => f.write_str(e),
        }
    }
}

/// An error a plugin returned (the API's `error` variant).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestError {
    /// A capability it needs is not granted.
    Denied(String),
    Stale,
    NotFound(String),
    Invalid(String),
    /// The user cancelled, or the plugin is being stopped.
    Cancelled,
    Failed(String),
}

impl GuestError {
    /// Whether this is the plugin failing, as opposed to an outcome the
    /// user or the host caused (cancelling, a missing grant, bad input).
    pub fn is_failure(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}

impl std::fmt::Display for GuestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(c) => match crate::types::denied_reason(c) {
                Some(reason) => f.write_str(&reason),
                None => write!(f, "permission {c} was not granted"),
            },
            Self::Stale => f.write_str("the document changed meanwhile"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Invalid(m) => write!(f, "invalid: {m}"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Failed(m) => f.write_str(m),
        }
    }
}

impl From<GuestError> for ide_core::IdeError {
    fn from(e: GuestError) -> Self {
        use ide_core::error::ErrorKind;
        let kind = match &e {
            GuestError::Denied(_) => ErrorKind::PermissionDenied,
            GuestError::Stale => ErrorKind::OutOfSync,
            GuestError::NotFound(_) => ErrorKind::NotFound,
            GuestError::Invalid(_) => ErrorKind::InvalidInput,
            GuestError::Cancelled => ErrorKind::Cancelled,
            GuestError::Failed(_) => ErrorKind::Internal,
        };
        ide_core::IdeError::new(kind, e.to_string())
    }
}

pub struct RuntimeSetup {
    pub plugin_id: String,
    pub version: String,
    /// Capabilities granted to the plugin.
    pub granted: Vec<Capability>,
    /// Whose grant this is (installed id, or the package directory of a
    /// linked or project plugin): what `net:ask` answers are remembered for.
    pub subject: ide_extension::ledger::Subject,
    pub host: Arc<dyn HostApi>,
    pub limits: Limits,
}

pub mod review;

pub struct Runtime {
    reviews: review::Mounts,
    store: Store<StoreData>,
    exports: Exports,
    limits: Limits,
    version: String,
}

/// What the component exports: the `plugin` world, plus optional interfaces.
struct Exports {
    run_target_validation: Option<wit_rtv::Guest>,
    run_anything: Option<wit_ra::Guest>,
    run_config_completion: Option<wit_rcc::Guest>,
    language_features: Option<wit_lf::Guest>,
    injections: Option<wit_inj::Guest>,
    plugin: bindings::Plugin,
    syntax: Option<wit_syntax::Guest>,
    providers: Option<wit_prov::Guest>,
    indexer: Option<wit_index::Guest>,
    file_actions: Option<wit_fa::Guest>,
    review: Option<review::provider::Guest>,
    views: Option<wit_view::Guest>,
    project_view: Option<wit_pvp::Guest>,
    project_view_inline: Option<wit_pvi::Guest>,
    semantic: Option<wit_sem::Guest>,
    details: Option<wit_detail::Guest>,
    diagnostics: Option<crate::wit_host::diagnostics_bindings::exports::openidea::plugin::diagnostics_provider::Guest>,
    hover: Option<wit_hover::Guest>,
    hover_append: Option<wit_ha::Guest>,
    editor_tab_title: Option<wit_tab::Guest>,
    commit_checks: Option<wit_cc::Guest>,
    inlay: Option<wit_inlay::Guest>,
    syntax_decorations: Option<wit_syn::Guest>,
    endpoints: Option<wit_endpoints::Guest>,
    search: Option<wit_search::Guest>,
    hover_actions: Option<wit_hia::Guest>,
    completion_list: Option<wit_cl::Guest>,
    inline_suggestions: Option<wit_is::Guest>,
    completion_resolve: Option<wit_cr::Guest>,
    rename: Option<wit_rename::Guest>,
    rename_policy: Option<wit_rename_policy::Guest>,
    api_provider: Option<wit_api_provider::Guest>,
    run_configurations: Option<wit_configs::Guest>,
    launch_configurations: Option<wit_launch::Guest>,
    execution_configurations: Option<wit_exec::Guest>,
    test_results: Option<wit_tests::Guest>,
    visibility: Option<crate::wit_host::visibility_bindings::exports::openidea::plugin::mcp_tool_visibility::Guest>,
    mcp: Option<crate::wit_host::mcp_bindings::exports::openidea::plugin::mcp_provider::Guest>,
}

/// An optional export the caller has checked for.
fn exported<T>(export: &Option<T>) -> wasmtime::Result<&T> {
    export.as_ref().ok_or_else(|| wasmtime::Error::msg("the plugin does not have this export"))
}

impl Runtime {
    pub fn instantiate(engine: &PluginEngine, component: &Component, setup: RuntimeSetup) -> Result<Self, String> {
        engine.ensure_epoch()?;
        let stderr = PluginStderr::new();
        // No preopened dirs, env, args or network: host imports are the only way out.
        let wasi = WasiCtx::builder().stderr(stderr.clone()).build();
        let now = Instant::now();
        let data = StoreData {
            caller_deadline: CallerDeadline::None,
            deadline: now + setup.limits.timeout,
            timeout: setup.limits.timeout,
            call_started: now,
            cancel: Arc::default(),
            limits: setup.limits,
            wasi,
            table: ResourceTable::new(),
            limiter: PluginLimiter::new(&setup.limits),
            stderr,
            plugin_id: setup.plugin_id,
            granted: setup.granted,
            answering: false,
            subject: setup.subject,
            host: setup.host,
            review_activation: None,
            invocation: Invocation::default(),
            interactive: false,
            picker: None,
            save_choice: None,
            lookup_cancel: None,
            can_present: false,
            in_mcp_call: false,
            checking_visibility: false,
            user_invoked: false,
            action_prompt_client: None,
            open_tasks: Vec::new(),
            last_report: None,
            host_io_grace_used: false,
            stall_allowance: MAX_HOST_STALL,
            in_run_configurations: false,
            active_fuel: setup.limits.fuel,
        };
        let mut store = Store::new(engine.engine()?, data);
        store.limiter(|d| &mut d.limiter);
        // Checked every epoch tick: the per-call deadline and cancellation.
        store.epoch_deadline_callback(|ctx| {
            let data = ctx.data();
            if data.cancel.is_set() {
                Err(wasmtime::Error::msg(CANCELLED))
            } else if Instant::now() >= data.deadline {
                Err(wasmtime::Error::msg(format!("timed out after {:?}", data.timeout)))
            } else {
                Ok(UpdateDeadline::Continue(1))
            }
        });
        arm(&mut store, &setup.limits, setup.limits.timeout).map_err(|e| e.to_string())?;
        let api_hint = |e: wasmtime::Error| {
            let msg = describe_trap(&e, &setup.limits, setup.limits.fuel);
            if msg.contains("openidea:plugin/") { link_error(&msg) } else { msg }
        };
        let pre = engine.linker()?.instantiate_pre(component).map_err(api_hint)?;
        let plugin_indices = bindings::PluginIndices::new(&pre).map_err(api_hint)?;
        let syntax_indices = wit_syntax::GuestIndices::new(&pre).ok();
        let index_indices = wit_index::GuestIndices::new(&pre).ok();
        let file_action_indices = wit_fa::GuestIndices::new(&pre).ok();
        let provider_indices = wit_prov::GuestIndices::new(&pre).ok();
        let review_indices = review::provider::GuestIndices::new(&pre).ok();
        let view_indices = wit_view::GuestIndices::new(&pre).ok();
        let semantic_indices = wit_sem::GuestIndices::new(&pre).ok();
        let detail_indices = wit_detail::GuestIndices::new(&pre).ok();
        use crate::wit_host::diagnostics_bindings::exports::openidea::plugin::diagnostics_provider as wit_diag;
        let diagnostics_indices = wit_diag::GuestIndices::new(&pre).ok();
        let hover_append_indices = wit_ha::GuestIndices::new(&pre).ok();
        let editor_tab_title_indices = wit_tab::GuestIndices::new(&pre).ok();
        let hover_indices = wit_hover::GuestIndices::new(&pre).ok();
        let commit_check_indices = wit_cc::GuestIndices::new(&pre).ok();
        let inlay_indices = wit_inlay::GuestIndices::new(&pre).ok();
        let syntax_decoration_indices = wit_syn::GuestIndices::new(&pre).ok();
        let endpoint_indices = wit_endpoints::GuestIndices::new(&pre).ok();
        let search_indices = wit_search::GuestIndices::new(&pre).ok();
        let project_view_indices = wit_pvp::GuestIndices::new(&pre).ok();
        let project_view_inline_indices = wit_pvi::GuestIndices::new(&pre).ok();
        let hover_actions_indices = wit_hia::GuestIndices::new(&pre).ok();
        let completion_list_indices = wit_cl::GuestIndices::new(&pre).ok();
        let inline_suggestions_indices = wit_is::GuestIndices::new(&pre).ok();
        let completion_resolve_indices = wit_cr::GuestIndices::new(&pre).ok();
        let rename_indices = wit_rename::GuestIndices::new(&pre).ok();
        let api_provider_indices = wit_api_provider::GuestIndices::new(&pre).ok();
        let rename_policy_indices = wit_rename_policy::GuestIndices::new(&pre).ok();
        let configs_indices = wit_configs::GuestIndices::new(&pre).ok();
        let launch_indices = wit_launch::GuestIndices::new(&pre).ok();
        let exec_indices = wit_exec::GuestIndices::new(&pre).ok();
        let tests_indices = wit_tests::GuestIndices::new(&pre).ok();
        let validation_indices = wit_rtv::GuestIndices::new(&pre).ok();
        let run_anything_indices = wit_ra::GuestIndices::new(&pre).ok();
        let run_config_completion_indices = wit_rcc::GuestIndices::new(&pre).ok();
        let lf_indices = wit_lf::GuestIndices::new(&pre).ok();
        let inj_indices = wit_inj::GuestIndices::new(&pre).ok();
        let visibility_indices =
            crate::wit_host::visibility_bindings::exports::openidea::plugin::mcp_tool_visibility::GuestIndices::new(
                &pre,
            )
            .ok();
        let mcp_indices =
            crate::wit_host::mcp_bindings::exports::openidea::plugin::mcp_provider::GuestIndices::new(&pre).ok();
        let instance = pre.instantiate(&mut store).map_err(api_hint)?;
        let visibility = visibility_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let mcp = mcp_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let run_configurations =
            configs_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let launch_configurations =
            launch_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let execution_configurations =
            exec_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let test_results = tests_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let language_features = lf_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let injections = inj_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let run_target_validation =
            validation_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let run_anything = run_anything_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let run_config_completion =
            run_config_completion_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let plugin = plugin_indices.load(&mut store, &instance).map_err(api_hint)?;
        let syntax = match syntax_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let providers = match provider_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let indexer = match index_indices {
            Some(i) => Some(i.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let file_actions = match file_action_indices {
            Some(i) => Some(i.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let views = match view_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let semantic = match semantic_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let details = match detail_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let diagnostics = match diagnostics_indices {
            Some(i) => Some(i.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let hover_append = hover_append_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let editor_tab_title =
            editor_tab_title_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let hover = match hover_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let commit_checks = match commit_check_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let inlay = match inlay_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let syntax_decorations = match syntax_decoration_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let search = search_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let project_view = project_view_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let project_view_inline =
            project_view_inline_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let hover_actions =
            hover_actions_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let completion_list =
            completion_list_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let inline_suggestions =
            inline_suggestions_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let completion_resolve =
            completion_resolve_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let rename = rename_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let api_provider = api_provider_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let rename_policy =
            rename_policy_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        let endpoints = match endpoint_indices {
            Some(indices) => Some(indices.load(&mut store, &instance).map_err(api_hint)?),
            None => None,
        };
        let review = review_indices.map(|i| i.load(&mut store, &instance)).transpose().map_err(api_hint)?;
        Ok(Self {
            reviews: Default::default(),
            store,
            exports: Exports {
                review,
                run_target_validation,
                run_anything,
                run_config_completion,
                language_features,
                injections,
                plugin,
                syntax,
                providers,
                views,
                project_view,
                project_view_inline,
                indexer,
                semantic,
                details,
                diagnostics,
                hover,
                hover_append,
                editor_tab_title,
                commit_checks,
                inlay,
                syntax_decorations,
                endpoints,
                search,
                hover_actions,
                completion_list,
                inline_suggestions,
                completion_resolve,
                rename,
                rename_policy,
                api_provider,
                run_configurations,
                launch_configurations,
                execution_configurations,
                test_results,
                mcp,
                visibility,
                file_actions,
            },
            limits: setup.limits,
            version: setup.version,
        })
    }

    pub fn activate(&mut self) -> Result<(), CallError> {
        let data = self.store.data();
        let ctx = wit_types::Context {
            plugin_id: data.plugin_id.clone(),
            plugin_version: self.version.clone(),
            api_version: API_VERSION.into(),
            capabilities: data.granted.iter().map(|c| c.to_string()).collect(),
        };
        self.call(Invocation::default(), self.limits.timeout, |e, store| {
            e.plugin.openidea_plugin_lifecycle().call_activate(store, &ctx)
        })
        .and_then(|r| r.map_err(|e| CallError::Guest(e.into())))
    }

    /// Best effort; errors are logged.
    pub fn deactivate(&mut self) {
        let data = self.store.data_mut();
        data.cancel.stop_writes();
        data.discard_write_sessions();
        if let Err(e) = self.call(Invocation::default(), self.limits.timeout, |e, store| {
            e.plugin.openidea_plugin_lifecycle().call_deactivate(store)
        }) {
            tracing::warn!(plugin = %self.store.data().plugin_id, "deactivate failed: {e}");
        }
    }

    /// Interrupts the running call when cancelled (the instance is then
    /// poisoned, like after a timeout). Reset when the next call starts.
    pub fn cancel_handle(&self) -> Arc<CallCancel> {
        self.store.data().cancel.clone()
    }

    pub(crate) fn with_caller_deadline<R>(&mut self, deadline: CallerDeadline, run: impl FnOnce(&mut Self) -> R) -> R {
        self.store.data_mut().caller_deadline = deadline;
        let result = run(self);
        self.store.data_mut().caller_deadline = CallerDeadline::None;
        result
    }

    fn call<R>(
        &mut self,
        invocation: Invocation,
        timeout: Duration,
        f: impl FnOnce(&Exports, &mut Store<StoreData>) -> wasmtime::Result<R>,
    ) -> Result<R, CallError> {
        arm(&mut self.store, &self.limits, timeout).map_err(|e| CallError::Trap(e.to_string()))?;
        self.store.data_mut().invocation = invocation;
        let result = f(&self.exports, &mut self.store);
        let data = self.store.data_mut();
        data.invocation = Invocation::default();
        data.interactive = false;
        if result.is_err() || data.cancel.token().is_cancelled() {
            data.discard_write_sessions();
        }
        // A guest can trap or return without answering the last lookup.
        data.picker = None;
        data.lookup_cancel = None;
        data.can_present = false;
        data.in_mcp_call = false;
        data.checking_visibility = false;
        data.user_invoked = false;
        data.action_prompt_client = None;
        for id in std::mem::take(&mut data.open_tasks) {
            data.host.task_end(id);
        }
        let stderr = data.drain_stderr();
        if !stderr.log.trim().is_empty() {
            tracing::info!(target: ide_core::redact::PROGRAM_OUTPUT, plugin = %data.plugin_id, "stderr: {}", clip(stderr.log, STDERR_CAPACITY).trim_end());
        }
        let active_fuel = data.active_fuel;
        match result {
            Ok(r) => Ok(r),
            Err(e) => {
                let mut msg = describe_trap(&e, &self.limits, active_fuel);
                // Typically the panic message: "panicked at src/lib.rs:1:2:\nboom".
                if !stderr.tail.is_empty() {
                    let tail = stderr.tail.join("\n");
                    msg = format!("{msg}\n{}", clip(tail, 2048));
                }
                Err(CallError::Trap(msg))
            }
        }
    }
}

fn pos_to_wit(p: ide_core::Pos) -> wit_types::Position {
    wit_types::Position { line: p.line, character: p.col }
}

fn range_to_wit(r: ide_core::Range) -> wit_types::Range {
    wit_types::Range { start: pos_to_wit(r.start), end: pos_to_wit(r.end) }
}

fn range_from_wit(r: wit_types::Range) -> ide_core::Range {
    ide_core::Range::new(
        ide_core::Pos::new(r.start.line, r.start.character),
        ide_core::Pos::new(r.end.line, r.end.character),
    )
}

fn location_from_wit(l: wit_types::Location) -> Location {
    Location { path: std::path::PathBuf::from(l.path), range: range_from_wit(l.range) }
}

fn doc_to_wit(d: &ProviderDocument) -> wit_prov::Document {
    wit_prov::Document { path: to_ipc(&d.path), language: d.language.clone(), version: d.version, text: d.text.clone() }
}

/// Resets the budgets for the next call: fuel, deadline, cancellation.
fn arm(store: &mut Store<StoreData>, limits: &Limits, timeout: Duration) -> wasmtime::Result<()> {
    store.set_fuel(limits.fuel)?;
    let data = store.data_mut();
    let now = Instant::now();
    data.call_started = now;
    data.deadline = now + timeout;
    data.timeout = timeout;
    data.last_report = None;
    data.host_io_grace_used = false;
    data.stall_allowance = MAX_HOST_STALL;
    data.active_fuel = limits.fuel;
    data.cancel.reset();
    // The callback above runs every tick and decides.
    store.set_epoch_deadline(1);
    Ok(())
}

fn bind_task_fuel_refill(linker: &mut Linker<StoreData>) -> wasmtime::Result<()> {
    use crate::wit_host::TaskRes;
    use crate::wit_host::bindings::openidea::plugin::tasks::{Host, HostTask};
    use wasmtime::StoreContextMut;
    use wasmtime::component::Resource;

    linker.allow_shadowing(true);
    let tasks_iface = format!("openidea:plugin/tasks@{}", ide_extension::ENGINE_VERSION);
    let mut inst = linker.instance(&tasks_iface)?;
    inst.func_wrap("begin", |mut caller: StoreContextMut<'_, StoreData>, (title, cancellable): (String, bool)| {
        let task = Host::begin(caller.data_mut(), title, cancellable)?;
        let fuel = caller.data().active_fuel;
        caller.set_fuel(fuel)?;
        Ok((task,))
    })?;
    inst.func_wrap(
        "[method]task.report",
        |mut caller: StoreContextMut<'_, StoreData>,
         (this, done, total, message): (Resource<TaskRes>, u32, Option<u32>, Option<String>)| {
            let refill = matches!(caller.data().table.get(&this)?, TaskRes::Call(_));
            HostTask::report(caller.data_mut(), this, done, total, message)?;
            if refill {
                let fuel = caller.data().active_fuel;
                caller.set_fuel(fuel)?;
            }
            Ok(())
        },
    )?;
    inst.func_wrap(
        "[method]task.is-cancelled",
        |mut caller: StoreContextMut<'_, StoreData>, (this,): (Resource<TaskRes>,)| {
            let refill = matches!(caller.data().table.get(&this)?, TaskRes::Call(_));
            let cancelled = HostTask::is_cancelled(caller.data_mut(), this)?;
            if refill {
                let fuel = caller.data().active_fuel;
                caller.set_fuel(fuel)?;
            }
            Ok((cancelled,))
        },
    )?;
    linker.allow_shadowing(false);
    Ok(())
}

fn describe_trap(e: &wasmtime::Error, limits: &Limits, active_fuel: u64) -> String {
    match e.downcast_ref::<wasmtime::Trap>() {
        Some(wasmtime::Trap::OutOfFuel) => format!("exceeded its CPU budget ({active_fuel} fuel per call)"),
        Some(wasmtime::Trap::Interrupt) => CANCELLED.to_owned(),
        Some(wasmtime::Trap::UnreachableCodeReached) => "crashed (panic / unreachable)".to_owned(),
        Some(trap) => format!("trapped: {trap}"),
        None => {
            let root = e.root_cause().to_string();
            if root.contains("table elements") {
                format!("{root} (table limit {} elements)", limits.table_elements)
            } else if root.contains("memory") {
                format!("{root} (memory limit {} MiB)", limits.memory_bytes >> 20)
            } else {
                root
            }
        }
    }
}

fn opt_clip(s: Option<String>, max: usize) -> Option<String> {
    s.map(|s| clip(s, max))
}

/// A call to one of the plugin's `[[exports]]`.
#[derive(Clone, Debug)]
pub struct ApiCall {
    /// The calling plugin's id.
    pub caller: String,
    pub root: PathBuf,
    pub api: String,
    pub method: String,
    /// JSON.
    pub params: Option<String>,
    /// All the plugin may use while it answers.
    pub granted: Vec<Capability>,
}

/// Most bytes an API's answer may have.
const MAX_API_ANSWER: usize = 4 << 20;

impl Runtime {
    /// The optional `api-provider` export (API 1.27). The inner error is the API's own answer.
    pub fn api_call(
        &mut self,
        call: &ApiCall,
        invocation: Invocation,
    ) -> Result<Result<String, GuestError>, CallError> {
        if self.exports.api_provider.is_none() {
            return Err(CallError::missing_export("api-provider"));
        }
        let data = self.store.data_mut();
        let granted = std::mem::replace(&mut data.granted, call.granted.clone());
        data.answering = true;
        let result = self.call(invocation, self.limits.timeout, |e, store| {
            let project = store.data_mut().new_project(call.root.clone())?;
            let result = exported(&e.api_provider)?.call_call(
                &mut *store,
                wasmtime::component::Resource::new_borrow(project.rep()),
                &call.caller,
                &call.api,
                &call.method,
                call.params.as_deref(),
            );
            store.data_mut().drop_project(project);
            result
        });
        let data = self.store.data_mut();
        data.granted = granted;
        data.answering = false;
        let invalid = |what: &str| Ok(Err(GuestError::Failed(format!("{}: the answer {what}", call.api))));
        match result? {
            Ok(answer) if answer.len() > MAX_API_ANSWER => invalid("exceeds 4 MiB"),
            Ok(answer) if serde_json::from_str::<serde::de::IgnoredAny>(&answer).is_err() => invalid("is not JSON"),
            Ok(answer) => Ok(Ok(answer)),
            Err(e) => Ok(Err(e.into())),
        }
    }

    /// Query the optional visibility provider without granting interactive command privileges.
    pub fn exposed_tools(&mut self, invocation: Invocation) -> Result<Vec<crate::ToolVisibility>, CallError> {
        if self.exports.visibility.is_none() {
            return Err(CallError::missing_export("mcp-tool-visibility"));
        }
        let result = self.call(invocation, self.limits.timeout, |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            store.data_mut().in_mcp_call = true;
            store.data_mut().checking_visibility = true;
            let result = exported(&e.visibility)?
                .call_exposed_tools(&mut *store, wasmtime::component::Resource::new_borrow(ctx.rep()));
            store.data_mut().drop_invocation(ctx);
            result
        })?;
        result.map_err(|e| CallError::Guest(e.into()))
    }

    /// Optional MCP export, with the same wall-clock and fuel budgets as commands.
    pub fn mcp_call(&mut self, tool: &str, arguments: &str, invocation: Invocation) -> Result<String, CallError> {
        if self.exports.mcp.is_none() {
            return Err(CallError::missing_export("mcp-provider"));
        }
        let has_window = invocation.client.is_some();
        let result = self.call(invocation, self.limits.timeout, |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            store.data_mut().can_present = has_window;
            store.data_mut().in_mcp_call = true;
            let result = exported(&e.mcp)?.call_call(
                &mut *store,
                tool,
                arguments,
                wasmtime::component::Resource::new_borrow(ctx.rep()),
            );
            store.data_mut().drop_invocation(ctx);
            result
        })?;
        let result = result.map_err(|e| CallError::Guest(e.into()))?;
        if result.len() > 4 << 20 {
            return Err(CallError::Guest(GuestError::Invalid("MCP result exceeds 4 MiB".into())));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
