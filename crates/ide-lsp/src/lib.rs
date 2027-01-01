//! Language server manager.
//!
//! Servers start lazily per `(server name, workspace root)` when a document of
//! a matching language opens. Several servers may serve one language (e.g.
//! `vtsls` + `eslint`); results are merged. Every request takes positions in
//! IDE coordinates (UTF-16, 0-based) and returns IDE types from [`types`],
//! never `lsp-types`, so the IPC surface stays stable.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

mod manager;
pub(crate) use manager::completion::COMPLETION_TIMEOUT;
pub(crate) use manager::navigation::{goto_is_empty, goto_method};
pub(crate) use manager::rename::{RENAME_ATTEMPTS, RENAME_RETRY_DELAY};
pub(crate) use manager::requests::{Decoding, STALE_RETRY_DELAY, is_timeout, rpc_err, unsupported};
pub(crate) use manager::servers::configuration::config_mentions;
pub(crate) use manager::servers::lifecycle::typescript_status_version;
pub(crate) use manager::servers::lookup::{is_local_jdtls, shared_builds};
mod features;
mod languages;
mod protocol;

mod server;

pub use features::injections::{InjectedRange, InjectionProvider, MAX_INJECTED_DOCUMENT_BYTES};
pub use features::inspect::{CheckedServer, DocumentCheck, FileInspection, InspectHost, InspectOptions};
pub use features::notebook::{NotebookCell, NotebookCellDoc, NotebookCellText, cell_uri, parse_cell_uri};
pub use features::scope::{CandidateFiles, CandidateFn, CandidateQuery, MAX_CANDIDATES};
use features::{injections, library_source, notebook, pull, scope, virtual_doc};
use languages::clang::arduino;
pub use languages::config::compose::{
    KUBERNETES as KUBERNETES_SCHEMA, detected_schema_with, helm_values_schema, is_compose_content,
    is_named_compose_file,
};
pub use languages::config::xml_catalog::bundled as bundled_xml_schema;
pub use languages::config::yaml_schema::{NO_SCHEMA_URL, YamlSchema};
use languages::config::{compose, xml_catalog};
use languages::dart::closing_labels;
use languages::dotnet::{razor, roslyn};
use languages::go::go_mod;
use languages::java::build_coordinator as java_build_coordinator;
pub use languages::java::build_coordinator::JavaBuildCoordinator;
pub use languages::java::jdtls::exception_breakpoints::JdtExceptionBreakpoints;
pub use languages::java::jdtls::jvm_inspect::JdtJvmInspector;
pub use languages::java::jdtls::redefine::JdtClassRedefiner;
pub use languages::java::jdtls::stream_trace::JdtStreamTracer;
pub use languages::java::{jdtls, project as java_project};
use languages::kotlin::debug_server as kotlin_lsp;
pub use languages::kotlin::debug_server::{KotlinDebugServer, KotlinDebugUnavailable};
pub use languages::kotlin::replace::{ReplaceScan, ReplaceUsage};
pub use languages::typescript::external_project::{LIBRARY_SCRIPT_BYTES_LIMIT, ScriptLibraries, script_lib_file};
use languages::typescript::{external_project, file_moves as ts_file_moves, parameter_hints as ts_parameter_hints};
use languages::unity::{shaders as unity_shaders, ui as unity_ui};
use languages::web::{angular, angular_rename, svelte_file_moves};
use languages::{python_lsp, unity};
pub use protocol::types;
pub use protocol::uri::{path_to_uri_string, uri_target, uri_to_path};
use protocol::{caps, convert, file_ops, uri};
#[doc(hidden)]
pub use server::NotificationHold;
pub use server::launch::{LaunchError, Launcher, ProcessLauncher};
pub use server::log::set_server_log_dir;
pub use server::message_requests::answer as answer_message_request;
pub use server::plugin_requests::plugin_method_allowed;
pub use server::trace;
use server::{handler, launch, loading, log as server_log};

use futures::future::join_all;
use futures::{FutureExt, StreamExt};
use ide_core::error::ErrorKind;
use ide_core::{
    CancellationToken, DocId, IdeError, IdeResult, LanguageId, Location, OutlineItem, Pos, Range, SharedSink, TextEdit,
    WorkspaceEdit,
};
use ide_jsonrpc::RpcError;
use ide_language::{LanguageRegistry, LanguageServerConfig};
use ide_text::AppliedChange;
use languages::web::angular_rename::Templates;
use lsp_types as lsp;
use parking_lot::{Mutex, RwLock};
use protocol::caps::{ServerCaps, SyncKind};
use protocol::convert::{Conv, lsp_range};
use protocol::text::{DocText, Encoding};
use protocol::types::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use server::{Conn, Running, Server};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

const DART_SERVER: &str = "dart";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Usages that arrive in parts count it from the last part.
const LONG_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a request waits for a server that is still initializing.
const START_WAIT: Duration = Duration::from_secs(10);
/// Once a matching server is ready, how much longer a request waits for still-starting
/// siblings so a nearly-ready one can contribute to the merged result.
const READY_GRACE: Duration = Duration::from_millis(200);
const KOTLIN_PEER_WAIT: Duration = Duration::from_secs(2);
/// A refactoring waits for kotlin-lsp to start: renaming Java alone would leave Kotlin calls behind.
const KOTLIN_REFACTOR_WAIT: Duration = Duration::from_secs(60);
/// Kotlin uses of a Java declaration, the versions of the open Kotlin buffers they were found in, and why the list
/// may be short.
#[derive(Default)]
pub(crate) struct KotlinScan {
    pub locations: Vec<Location>,
    pub versions: std::collections::HashMap<PathBuf, i32>,
    pub incomplete: Option<ReferencesIncomplete>,
}
pub type ApplyEditHook = Arc<dyn Fn(WorkspaceEdit) -> bool + Send + Sync>;
/// Adjusts a server's configuration (env, initialization options) from user
/// settings before each launch; receives the server's workspace root.
pub type ConfigFn = dyn Fn(&mut LanguageServerConfig, &Path) + Send + Sync;
pub type ConfigHook = Arc<ConfigFn>;
/// Prepares dependencies on a blocking worker immediately before launching an installed server.
pub type PrepareFn = dyn Fn(&LanguageServerConfig, &Path, &CancellationToken) + Send + Sync;
/// The servers a language uses, from its definition's list (user settings
/// disable some and add others).
pub type ServersFn = dyn Fn(&LanguageId, &[LanguageServerConfig]) -> Vec<LanguageServerConfig> + Send + Sync;

struct Attached {
    server: Arc<Server>,
    /// Instance generation the document was `didOpen`ed on, if any.
    opened_gen: Option<u64>,
}

struct DocState {
    path: PathBuf,
    /// `path` with links resolved, to recognise a document under another name.
    canonical: PathBuf,
    uri: lsp::Uri,
    language: LanguageId,
    version: i32,
    text: Arc<DocText>,
    servers: Vec<Attached>,
    /// `yaml.schemas` key this YAML document is associated with by its content (Compose,
    /// Kubernetes, OpenAPI) or its Helm chart (`values.schema.json`).
    detected_schema: Option<std::borrow::Cow<'static, str>>,
    /// The Helm chart schema found next to this values file when it was opened.
    helm_schema: Option<String>,
    /// The notebook a code cell belongs to: synced through `notebookDocument/*`, not as a file.
    notebook: Option<PathBuf>,
    /// When the document was opened: diagnostics published before belong to an earlier opening.
    opened: std::time::Instant,
    /// When the servers last got new text (open or change): diagnostics published before are stale.
    changed: std::time::Instant,
    flutter_outline: Option<FlutterOutline>,
    /// The `textDocument/documentSymbol` request in flight for the current text, joined by every
    /// caller: the outline, Code Vision, gutter markers and Next Method each ask after an edit.
    symbols: Option<SymbolsRequest>,
    /// The Dart server's closing labels for the current text; dropped on the next change.
    closing_labels: Option<ClosingLabels>,
    /// The last semantic tokens a server sent with a `resultId`, to ask it for a delta next.
    semantic_tokens: Option<SemanticTokensResult>,
    /// The server instance whose whole-file semantic tokens failed for this document (gopls refuses
    /// files over 100 KB): until it restarts, the editor asks it for the visible ranges instead.
    semantic_by_range: Option<(ide_core::ServerId, u64)>,
}

struct ClosingLabels {
    server: ide_core::ServerId,
    generation: u64,
    hints: Vec<InlayHint>,
}

struct SemanticTokensResult {
    server: ide_core::ServerId,
    generation: u64,
    result_id: String,
    /// The server's relative encoding, which its delta edits index into.
    data: Arc<Vec<i64>>,
}

type SymbolsAnswer = IdeResult<Option<Vec<OutlineItem>>>;
type SharedSymbols = futures::future::Shared<futures::future::BoxFuture<'static, SymbolsAnswer>>;

struct SymbolsRequest {
    version: i32,
    /// The instances asked; a restart or another server becoming ready asks again.
    servers: Vec<(ide_core::ServerId, u64)>,
    /// Weak: when every caller gives up, the request is dropped (and cancelled).
    answer: futures::future::WeakShared<futures::future::BoxFuture<'static, SymbolsAnswer>>,
}

/// The widget tree last published for a document, valid while that server instance runs.
/// ponytail: positions lag edits until the server's next publish, which follows each analysis.
struct FlutterOutline {
    server: ide_core::ServerId,
    generation: u64,
    items: Vec<OutlineItem>,
}

impl DocState {
    /// `language_id`: what the receiving server knows the document's language as.
    fn did_open_params(&self, language_id: &str) -> Value {
        json!({
            "textDocument": {
                "uri": self.uri,
                "languageId": language_id,
                "version": self.version,
                "text": self.text.as_str(),
            }
        })
    }
}

/// A server instance a request can be sent to.
#[derive(Clone)]
struct Target {
    server: Arc<Server>,
    run: Running,
    /// The capabilities for the document asked about, when registrations scoped to some
    /// documents select it (Roslyn's Razor features); the instance's otherwise.
    doc_caps: Option<Arc<ServerCaps>>,
}

/// A target's capabilities: its document's, or the instance's (read-locked).
enum CapsRef<'a> {
    Instance(parking_lot::RwLockReadGuard<'a, ServerCaps>),
    Document(&'a ServerCaps),
}

impl std::ops::Deref for CapsRef<'_> {
    type Target = ServerCaps;
    fn deref(&self) -> &ServerCaps {
        match self {
            Self::Instance(caps) => caps,
            Self::Document(caps) => caps,
        }
    }
}

impl Target {
    /// A target not tied to one document.
    fn new(server: Arc<Server>, run: Running) -> Self {
        Self { server, run, doc_caps: None }
    }
    fn enc(&self) -> Encoding {
        self.run.caps.read().encoding
    }
    fn caps(&self) -> CapsRef<'_> {
        match &self.doc_caps {
            Some(caps) => CapsRef::Document(caps),
            None => CapsRef::Instance(self.run.caps.read()),
        }
    }
}

struct DocSnap {
    version: i32,
    path: PathBuf,
    uri: lsp::Uri,
    language: LanguageId,
    text: Arc<DocText>,
    servers: Vec<Arc<Server>>,
    /// [`DocState::opened`].
    opened: std::time::Instant,
    /// [`DocState::changed`].
    changed: std::time::Instant,
}

impl DocSnap {
    fn ident(&self) -> Value {
        json!({ "uri": self.uri })
    }
    fn position(&self, t: &Target, pos: Pos) -> lsp::Position {
        self.text.ide_to_lsp(t.enc(), pos)
    }
    fn range(&self, t: &Target, r: Range) -> lsp::Range {
        lsp_range(&self.text, t.enc(), r)
    }
    fn pos_params(&self, t: &Target, pos: Pos) -> Value {
        json!({ "textDocument": self.ident(), "position": self.position(t, pos) })
    }
    /// Whether `t` is asked about `pos`: the Angular server not about the
    /// TypeScript outside a component's template and styles (see [`angular`]).
    fn asks(&self, t: &Target, pos: Pos) -> bool {
        t.server.name != angular::SERVER
            || angular::serves_position(self.language.as_str(), self.text.as_str(), self.text.byte_offset(pos))
    }
}

/// Receives the folders outside the project that servers want watched.
pub type WatchRootsFn = dyn Fn(Vec<PathBuf>) + Send + Sync;

pub type JdtlsSharedFn = dyn Fn() -> bool + Send + Sync;

/// Whether the user blocked background network requests (`general.blockBackgroundRequests`).
pub type RequestsBlockedFn = dyn Fn() -> bool + Send + Sync;

/// Returns the active UI locale setting (`appearance.locale`, e.g. `"zh"` or `"en"`).
pub type LocaleFn = dyn Fn() -> String + Send + Sync;

/// Maps OpenIDEA's `appearance.locale` setting to an IETF BCP 47 tag for LSP `initialize.locale`.
/// Matches `LOCALES` in `src/platform/i18n.ts`; explicit BCP 47 tags pass through normalized,
/// while empty / `system` / `auto` fall back to `"en"`.
pub fn lsp_locale(setting: &str) -> String {
    let trimmed = setting.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") || trimmed.eq_ignore_ascii_case("auto") {
        return "en".into();
    }
    let normalized = trimmed.replace('_', "-");
    match normalized.to_ascii_lowercase().as_str() {
        "en" => "en".into(),
        "zh" => "zh-CN".into(),
        "zh-tw" => "zh-TW".into(),
        "ko" => "ko".into(),
        "fr" => "fr".into(),
        "pl" => "pl".into(),
        "pt" => "pt-BR".into(),
        "es" => "es-MX".into(),
        "tr" => "tr-TR".into(),
        "ru" => "ru".into(),
        _ => normalized,
    }
}

#[derive(Default)]
struct JdtlsWorkspace {
    initialized: bool,
    shared: bool,
    roots: Vec<PathBuf>,
    transitioning: bool,
}

pub struct LspManager {
    me: Weak<LspManager>,
    project_root: PathBuf,
    content_roots: RwLock<Vec<PathBuf>>,
    /// Maven projects linked from outside `project_root`. Both Java analyzers
    /// import them as workspace folders; jdtls keeps `projectConfigurations`
    /// unset so the opened root is still discovered automatically.
    jdtls_import_roots: RwLock<Vec<PathBuf>>,
    /// The ones of these the POM of `project_root` lists as modules (`<module>../core</module>`).
    own_maven_modules: RwLock<Vec<PathBuf>>,
    /// Folders of Maven or Gradle builds inside `project_root` (canonical). Two or more
    /// independent builds share one java-analyzer at the opened
    /// root, so navigation between them reaches workspace sources, not library copies.
    linked_build_roots: RwLock<Vec<PathBuf>>,
    /// Set but not applied yet ([`Self::apply_linked_build_roots`]).
    next_linked_build_roots: Mutex<Option<Vec<PathBuf>>>,
    java_build_exclusions: RwLock<ide_vfs::ExcludeMatcher>,
    /// The projects of a workspace window, as a container or attached to the opened one.
    java_workspace_projects: RwLock<Vec<PathBuf>>,
    /// Those of [`Self::java_workspace_projects`] with a `pom.xml` at their top, when there are two
    /// or more: they share one java-analyzer at the window's root, which imports each of them as a
    /// workspace folder. Empty otherwise.
    java_workspace_members: RwLock<Vec<PathBuf>>,
    languages: Arc<LanguageRegistry>,
    sink: SharedSink,
    launcher: Arc<dyn Launcher>,
    runtime: tokio::runtime::Handle,
    servers: Mutex<Vec<Arc<Server>>>,
    docs: Mutex<HashMap<DocId, DocState>>,
    apply_edit_hook: RwLock<Option<ApplyEditHook>>,
    applied_edits: tokio::sync::broadcast::Sender<(ide_core::ServerId, WorkspaceEdit)>,
    config_hook: RwLock<Option<ConfigHook>>,
    prepare_hook: RwLock<Option<Arc<PrepareFn>>>,
    servers_hook: RwLock<Option<Arc<ServersFn>>>,
    candidates_hook: RwLock<Option<Arc<CandidateFn>>>,
    excludes_hook: RwLock<Option<Arc<external_project::ExcludesFn>>>,
    /// Script libraries by contributor ([`Self::set_script_libraries`]).
    script_libraries: Mutex<BTreeMap<String, ScriptLibraries>>,
    watch_roots_hook: RwLock<Option<Arc<WatchRootsFn>>>,
    jdtls_shared_hook: RwLock<Option<Arc<JdtlsSharedFn>>>,
    locale_hook: RwLock<Option<Arc<LocaleFn>>>,
    requests_blocked_hook: RwLock<Option<Arc<RequestsBlockedFn>>>,
    jdtls_workspace: Mutex<JdtlsWorkspace>,
    java_build_coordinator: RwLock<Arc<JavaBuildCoordinator>>,
    reconfigure_lock: tokio::sync::Mutex<()>,
    shutting_down: AtomicBool,
    execution_allowed: AtomicBool,
    java_usages_warned: AtomicBool,
    /// java-debug DAP port → the module path whose jdtls serves it, and the session token
    /// java-debug 0.60.1+ requires on each connection.
    debug_servers: Mutex<HashMap<u16, (PathBuf, Option<String>)>>,
    configuration_cache: Arc<Mutex<jdtls::configuration::ConfigurationCache>>,
    /// Generated Java sources last reported per Maven root; see
    /// [`LspManager::notify_generated_sources`].
    generated_sources: Mutex<HashMap<PathBuf, HashMap<PathBuf, std::time::SystemTime>>>,
    /// `window/showMessage` texts already surfaced; servers repeat them on every restart/reconfigure.
    shown_messages: Mutex<HashSet<(String, String)>>,
    /// go.mod files whose upgrades gopls has been asked to check this session.
    go_mod_checked: Mutex<HashSet<PathBuf>>,
    go_mod_queries: Mutex<go_mod::Queries>,
    /// Virtual (non-`file:`) URIs a server returned, by the server that owns them.
    virtual_origins: Mutex<HashMap<String, ide_core::ServerId>>,
    /// Contents fetched for virtual URIs.
    virtual_docs: Mutex<HashMap<String, VirtualDocument>>,
    /// Modification time of the archive behind a cached library class, so a jar
    /// replaced in place (a SNAPSHOT installed again) is read again.
    virtual_stamps: Mutex<HashMap<String, virtual_doc::ArchiveStamp>>,
    injections: injections::State,
    /// Open notebooks by path. Locked before `docs` when both are.
    notebooks: Mutex<HashMap<PathBuf, notebook::NotebookState>>,
    /// The HTML of open Razor documents, for Roslyn's HTML requests.
    razor: razor::State,
    java_classpath_revision: std::sync::atomic::AtomicU64,
}

fn runtime_handle() -> tokio::runtime::Handle {
    static FALLBACK: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    tokio::runtime::Handle::try_current().unwrap_or_else(|_| {
        FALLBACK
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("ide-lsp")
                    .enable_all()
                    .build()
                    .expect("build ide-lsp runtime")
            })
            .handle()
            .clone()
    })
}

/// Sends the user's `didOpen` for `path`, closing a transient copy of the file
/// first (one a references search opened).
fn user_did_open(server: &Server, run: &Running, path: &Path, uri: &lsp::Uri, params: Value) {
    if server.take_transient(path, run.generation)
        && let Err(e) = run.peer.notify("textDocument/didClose", json!({ "textDocument": { "uri": uri } }))
    {
        tracing::debug!("{}: didClose: {e}", server.name);
    }
    if let Err(e) = run.peer.notify("textDocument/didOpen", params) {
        tracing::debug!("{}: didOpen: {e}", server.name);
    }
}

/// No target for `feature`: names the running servers that lack it, so the UI can
/// tell "the server can't do this" from "no server is running" (the UI's
/// `unavailableText` matches the "… doesn't support …" wording).
/// vscode-css-language-server, which lists a selector's own rule among its references.
const CSS_SERVER: &str = "vscode-css-language-server";

/// Folds per-server results: any success wins over errors; errors surface only
/// when every server failed (cancellation first).
struct Outcome<T> {
    value: Option<T>,
    error: Option<IdeError>,
}

impl<T> Outcome<T> {
    fn new() -> Self {
        Self { value: None, error: None }
    }
    fn fail(&mut self, e: IdeError) {
        if e.kind == ErrorKind::Cancelled || self.error.is_none() {
            self.error = Some(e);
        }
    }
    fn finish(self, empty: T) -> IdeResult<T> {
        match (self.value, self.error) {
            (Some(v), _) => Ok(v),
            (None, Some(e)) => Err(e),
            (None, None) => Ok(empty),
        }
    }
}

impl Decoding {
    /// Text the server decoded itself: no raw bytes here to re-read.
    fn server_text() -> Self {
        Decoding { encoding: "utf-8".into(), has_bom: false, can_reload: false }
    }
}

/// Receives the implementations found so far, before a slower search for the rest.
type Partial<'a> = Option<&'a (dyn Fn(Vec<Location>) + Send + Sync)>;

/// Receives the references found so far, before a slower search for the rest.
pub type PartialReferences<'a> = Option<&'a (dyn Fn(References) + Send + Sync)>;

/// `first`, then those of `more` not in it (same file and start).
fn merge_locations(first: Vec<Location>, more: Vec<Location>) -> Vec<Location> {
    let mut seen: HashSet<(PathBuf, Pos)> = first.iter().map(|l| (l.path.to_path_buf(), l.range.start)).collect();
    let mut out = first;
    out.extend(more.into_iter().filter(|l| seen.insert((l.path.to_path_buf(), l.range.start))));
    out
}

impl LspManager {
    pub fn new(project_root: PathBuf, languages: Arc<LanguageRegistry>, sink: SharedSink) -> Arc<Self> {
        Self::with_launcher(project_root, languages, sink, Arc::new(ProcessLauncher))
    }

    /// Like [`LspManager::new`] with a custom way of starting servers (tests, remote setups).
    pub fn with_launcher(
        project_root: PathBuf,
        languages: Arc<LanguageRegistry>,
        sink: SharedSink,
        launcher: Arc<dyn Launcher>,
    ) -> Arc<Self> {
        Arc::<Self>::new_cyclic(|me| Self {
            me: me.clone(),
            project_root,
            content_roots: RwLock::new(Vec::new()),
            jdtls_import_roots: RwLock::new(Vec::new()),
            own_maven_modules: RwLock::new(Vec::new()),
            linked_build_roots: RwLock::new(Vec::new()),
            next_linked_build_roots: Mutex::new(None),
            java_build_exclusions: RwLock::new(ide_vfs::ExcludeMatcher::new(&[])),
            java_workspace_projects: RwLock::new(Vec::new()),
            java_workspace_members: RwLock::new(Vec::new()),
            languages,
            sink: {
                let me = me.clone();
                Arc::new(move |event| {
                    if let Some(mgr) = me.upgrade() {
                        if let Some(event) = mgr.map_injected_event(event) {
                            sink.emit(event);
                        }
                    } else {
                        sink.emit(event);
                    }
                })
            },
            launcher,
            runtime: runtime_handle(),
            servers: Mutex::new(Vec::new()),
            docs: Mutex::new(HashMap::new()),
            apply_edit_hook: RwLock::new(None),
            applied_edits: tokio::sync::broadcast::channel(64).0,
            config_hook: RwLock::new(None),
            prepare_hook: RwLock::new(None),
            servers_hook: RwLock::new(None),
            candidates_hook: RwLock::new(None),
            excludes_hook: RwLock::new(None),
            script_libraries: Mutex::default(),
            watch_roots_hook: RwLock::new(None),
            jdtls_shared_hook: RwLock::new(None),
            locale_hook: RwLock::new(None),
            requests_blocked_hook: RwLock::new(None),
            jdtls_workspace: Mutex::new(Default::default()),
            java_build_coordinator: RwLock::new(Arc::default()),
            reconfigure_lock: tokio::sync::Mutex::new(()),
            shutting_down: AtomicBool::new(false),
            execution_allowed: AtomicBool::new(true),
            java_usages_warned: AtomicBool::new(false),
            debug_servers: Mutex::new(HashMap::new()),
            configuration_cache: Arc::new(Mutex::new(Default::default())),
            generated_sources: Mutex::new(HashMap::new()),
            shown_messages: Mutex::new(HashSet::new()),
            go_mod_checked: Mutex::new(HashSet::new()),
            go_mod_queries: Mutex::new(go_mod::Queries::default()),
            virtual_origins: Mutex::new(HashMap::new()),
            virtual_docs: Mutex::new(HashMap::new()),
            virtual_stamps: Mutex::new(HashMap::new()),
            injections: injections::State::default(),
            notebooks: Mutex::new(HashMap::new()),
            razor: razor::State::default(),
            java_classpath_revision: Default::default(),
        })
    }

    pub(crate) fn sink(&self) -> &SharedSink {
        &self.sink
    }

    /// True the first time `server` shows `text` in this project.
    pub(crate) fn first_message(&self, server: &str, text: &str) -> bool {
        self.shown_messages.lock().insert((server.to_owned(), text.to_owned()))
    }

    /// Whether `server` has shown a message containing `needle` in this project.
    pub(crate) fn shown_message_containing(&self, server: &str, needle: &str) -> bool {
        self.shown_messages.lock().iter().any(|(s, text)| s == server && text.contains(needle))
    }

    pub(crate) fn apply_edit_hook(&self) -> Option<ApplyEditHook> {
        self.apply_edit_hook.read().clone()
    }

    // ---- file operations (`workspace/willRenameFiles`, `workspace/didRenameFiles`) ----
}

impl Drop for LspManager {
    fn drop(&mut self) {
        for s in self.servers.get_mut().iter() {
            if let Some(run) = s.running() {
                run.peer.kill();
            }
        }
    }
}

#[cfg(test)]
mod send_check {
    use super::*;

    fn assert_send<T: Send>(_: T) {}

    #[allow(dead_code, unreachable_code, clippy::diverging_sub_expression)]
    fn futures_are_send(m: &LspManager) {
        let doc = DocId(1);
        assert_send(m.completion(doc, Pos::default(), None, CancellationToken::new()));
        assert_send(m.hover(doc, Pos::default(), CancellationToken::new()));
        assert_send(m.code_lens(doc, true));
        assert_send(m.workspace_symbols("", CancellationToken::new()));
        assert_send(m.call_hierarchy(doc, Pos::default(), HierarchyDirection::Incoming, CancellationToken::new()));
        assert_send(m.restart(ide_core::ServerId(1)));
        assert_send(m.shutdown_all());
        assert_send(m.semantic_tokens(doc));
        assert_send(m.code_actions(doc, Range::default(), vec![]));
        assert_send(m.will_rename_files(&[], CancellationToken::new()));
    }
}

#[cfg(test)]
mod fsharp_signature_routing_tests {
    use super::*;

    // `.fsi` files are their own language (own grammar) but belong to the same F# server.
    #[tokio::test]
    async fn signature_files_share_the_source_server_and_are_opened_as_fsharp() {
        let workspace = tempfile::tempdir().unwrap();
        let languages = Arc::new(LanguageRegistry::load(None).unwrap());
        let manager = LspManager::new(workspace.path().to_owned(), languages, Arc::new(|_: ide_core::IdeEvent| {}));
        let route = |id: &str, file: &str| {
            let language = LanguageId::new(id);
            let config = manager.languages.get(&language).unwrap();
            manager.server_for(&config.language_servers[0], &language, &workspace.path().join(file))
        };

        let source = route("fsharp", "Library.fs");
        let signature = route("fsharp.signature", "Library.fsi");

        assert_eq!(source.id, signature.id);
        assert_eq!(manager.languages.server_language_id(&LanguageId::new("fsharp.signature"), &source.name), "fsharp");
    }
}

#[cfg(test)]
mod lsp_locale_tests {
    use super::lsp_locale;

    #[test]
    fn maps_ui_locales_to_bcp47_tags() {
        for (setting, expected) in [
            ("en", "en"),
            ("zh", "zh-CN"),
            ("zh-TW", "zh-TW"),
            ("zh_tw", "zh-TW"),
            ("ko", "ko"),
            ("fr", "fr"),
            ("pl", "pl"),
            ("pt", "pt-BR"),
            ("es", "es-MX"),
            ("tr", "tr-TR"),
            ("ru", "ru"),
            ("zh-CN", "zh-CN"),
            ("ja_JP", "ja-JP"),
            ("", "en"),
            ("system", "en"),
            ("auto", "en"),
        ] {
            assert_eq!(lsp_locale(setting), expected, "setting={setting:?}");
        }
    }
}

#[cfg(test)]
mod stale_generation_state_tests {
    use super::*;
    use ide_core::{IdeEvent, SymbolKind};
    use ide_jsonrpc::{NoopHandler, Peer};

    struct Missing;
    impl Launcher for Missing {
        fn launch(
            &self,
            _: &LanguageServerConfig,
            _: &Path,
            _: Arc<dyn ide_jsonrpc::Handler>,
            _: Box<dyn Fn(String) + Send + Sync>,
        ) -> Result<Peer, LaunchError> {
            Err(LaunchError::Missing)
        }
    }

    fn start(server: &Arc<Server>) -> u64 {
        let generation = server.begin_start().unwrap();
        let run = Running {
            generation,
            peer: Peer::connect(tokio::io::empty(), tokio::io::sink(), Arc::new(NoopHandler)),
            caps: Arc::new(RwLock::new(ServerCaps::parse(json!({
                "textDocumentSync": { "openClose": true, "change": 1 }
            })))),
            watchers: Default::default(),
            documents: Default::default(),
            opened_projects: Default::default(),
            trace: Default::default(),
            workspace_projects: Default::default(),
            roslyn_projects_loaded: Default::default(),
        };
        assert!(server.mark_ready(generation, run));
        generation
    }

    fn outline_item(name: &str) -> OutlineItem {
        let range = Range::new(Pos::new(0, 0), Pos::new(0, 9));
        OutlineItem {
            name: name.into(),
            detail: None,
            kind: SymbolKind::Widget,
            range,
            selection_range: range,
            children: Vec::new(),
            visibility: None,
            implements: None,
            self_type: None,
        }
    }

    /// The notification handler can still reach these setters after a generation check;
    /// a closed generation must not replace outline or closing-label state already stored.
    #[tokio::test]
    async fn stale_closed_generation_does_not_overwrite_outline_or_closing_labels() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("pubspec.yaml"), "name: demo\n").unwrap();
        let path = root.path().join("main.dart");
        let text = "Center(\n  child: Text('x'))\n";
        std::fs::write(&path, text).unwrap();
        let mgr = LspManager::with_launcher(
            dunce::canonicalize(root.path()).unwrap(),
            Arc::new(LanguageRegistry::load(None).unwrap()),
            Arc::new(|_: IdeEvent| {}),
            Arc::new(Missing),
        );
        let language = LanguageId::new("dart");
        let config = mgr.languages.get(&language).unwrap();
        let dart = config.language_servers.iter().find(|s| s.name == "dart").unwrap();
        let server = mgr.server_for(dart, &language, &path);
        let generation = start(&server);
        let doc = DocId::next();
        mgr.did_open(doc, &path, &language, 1, text);

        assert!(mgr.set_flutter_outline(&path, &server, generation, Some(vec![outline_item("Text")])));
        assert_eq!(mgr.flutter_outline(doc).unwrap()[0].name, "Text");

        let labels: Vec<closing_labels::Label> = serde_json::from_value(json!([
            { "range": {"start":{"line":1,"character":9},"end":{"line":1,"character":18}}, "label": "Text" },
            { "range": {"start":{"line":0,"character":0},"end":{"line":1,"character":19}}, "label": "Center" },
        ]))
        .unwrap();
        assert!(mgr.set_closing_labels(&path, &server, generation, Encoding::Utf16, labels));
        let whole = Range::new(Pos::new(0, 0), Pos::new(2, 0));
        assert_eq!(mgr.closing_label_hints(doc, whole)[0].label, "// Text // Center");

        let sink: SharedSink = Arc::new(|_: IdeEvent| {});
        let run = server.begin_stop(&sink, true).unwrap();
        server.end_stop(run.generation, &sink);
        assert!(!server.is_live(generation));

        let stale_labels: Vec<closing_labels::Label> = serde_json::from_value(json!([
            { "range": {"start":{"line":1,"character":9},"end":{"line":1,"character":18}}, "label": "Icon" },
        ]))
        .unwrap();
        mgr.set_flutter_outline(&path, &server, generation, Some(vec![outline_item("Icon")]));
        mgr.set_closing_labels(&path, &server, generation, Encoding::Utf16, stale_labels);

        let stored_outline =
            mgr.docs.lock().get(&doc).unwrap().flutter_outline.as_ref().map(|o| o.items[0].name.clone());
        assert_eq!(
            stored_outline.as_deref(),
            Some("Text"),
            "a closed generation must not overwrite the stored Flutter outline"
        );
        let stored_labels =
            mgr.docs.lock().get(&doc).unwrap().closing_labels.as_ref().map(|c| c.hints[0].label.clone());
        assert_eq!(
            stored_labels.as_deref(),
            Some("// Text // Center"),
            "a closed generation must not overwrite the stored closing labels"
        );
    }
}

#[cfg(test)]
mod ready_targets_tests {
    use super::*;
    use ide_jsonrpc::{NoopHandler, Peer};

    fn manager() -> Arc<LspManager> {
        LspManager::new(
            PathBuf::from("/p"),
            Arc::new(LanguageRegistry::load(None).unwrap()),
            Arc::new(|_: ide_core::IdeEvent| {}),
        )
    }

    fn server(name: &str) -> Arc<Server> {
        let cfg: LanguageServerConfig = toml::from_str(&format!("name = \"{name}\"\ncommand = \"{name}\"")).unwrap();
        Arc::new(Server::new(cfg, PathBuf::from("/p"), LanguageId::new("python")))
    }

    fn running(generation: u64, caps: Value) -> Running {
        Running {
            generation,
            peer: Peer::connect(tokio::io::empty(), tokio::io::sink(), Arc::new(NoopHandler)),
            caps: Arc::new(RwLock::new(ServerCaps::parse(caps))),
            watchers: Default::default(),
            documents: Default::default(),
            opened_projects: Default::default(),
            workspace_projects: Default::default(),
            roslyn_projects_loaded: Default::default(),
            trace: Default::default(),
        }
    }

    fn make_ready(server: &Arc<Server>, caps: Value) {
        let generation = server.begin_start().unwrap();
        assert!(server.mark_ready(generation, running(generation, caps)));
        server.announce_ready(generation);
    }

    fn complete_start(server: &Arc<Server>, generation: u64, caps: Value) {
        assert!(server.mark_ready(generation, running(generation, caps)));
        server.announce_ready(generation);
    }

    fn hover_caps() -> Value {
        json!({ "hoverProvider": true })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ready_matching_server_does_not_wait_for_starting_sibling() {
        let manager = manager();
        let ready = server("basedpyright");
        make_ready(&ready, hover_caps());
        let starting = server("ruff");
        let _generation = starting.begin_start().unwrap();
        let servers = [ready.clone(), starting];

        let targets = tokio::time::timeout(
            Duration::from_secs(1),
            manager.popup_targets_for(&servers, None, |caps| caps.has("hoverProvider")),
        )
        .await
        .expect("a ready hover server must answer without waiting for its starting sibling");
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].server.id, ready.id);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ready_non_matching_server_does_not_shortcut_a_starting_matching_server() {
        let manager = manager();
        let ready = server("ruff");
        make_ready(&ready, json!({ "formattingProvider": true }));
        let starting = server("basedpyright");
        let generation = starting.begin_start().unwrap();
        let finishing = starting.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            complete_start(&finishing, generation, hover_caps());
        });
        let servers = [ready, starting.clone()];

        let targets = tokio::time::timeout(
            Duration::from_secs(2),
            manager.popup_targets_for(&servers, None, |caps| caps.has("hoverProvider")),
        )
        .await
        .expect("the request must keep waiting for the only matching server");
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].server.id, starting.id);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_request_whose_result_stays_waits_for_every_server() {
        let manager = manager();
        let ready = server("basedpyright");
        make_ready(&ready, json!({ "referencesProvider": true }));
        let starting = server("ruff");
        let generation = starting.begin_start().unwrap();
        let finishing = starting.clone();
        tokio::spawn(async move {
            tokio::time::sleep(READY_GRACE * 3).await;
            complete_start(&finishing, generation, json!({ "referencesProvider": true }));
        });
        let servers = [ready.clone(), starting.clone()];

        let targets = manager.ready_targets(&servers, |caps| caps.has("referencesProvider")).await;
        assert_eq!(targets.iter().map(|t| t.server.id).collect::<Vec<_>>(), vec![ready.id, starting.id]);
    }

    #[tokio::test]
    async fn matching_targets_keep_input_server_order() {
        let manager = manager();
        let first = server("first");
        make_ready(&first, hover_caps());
        let second = server("second");
        make_ready(&second, hover_caps());
        let servers = [first.clone(), second.clone()];

        let targets = manager.popup_targets_for(&servers, None, |caps| caps.has("hoverProvider")).await;
        assert_eq!(targets.iter().map(|t| t.server.id).collect::<Vec<_>>(), vec![first.id, second.id]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sibling_becoming_ready_within_grace_is_included() {
        let manager = manager();
        let ready = server("basedpyright");
        make_ready(&ready, hover_caps());
        let starting = server("ruff");
        let generation = starting.begin_start().unwrap();
        let finishing = starting.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            complete_start(&finishing, generation, hover_caps());
        });
        let servers = [ready.clone(), starting.clone()];

        let targets = tokio::time::timeout(
            Duration::from_secs(2),
            manager.popup_targets_for(&servers, None, |caps| caps.has("hoverProvider")),
        )
        .await
        .expect("the sibling becoming ready within the grace should merge into the result");
        assert_eq!(targets.iter().map(|t| t.server.id).collect::<Vec<_>>(), vec![ready.id, starting.id]);
    }
}
