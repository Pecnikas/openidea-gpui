//! The host side of the `openidea:plugin@1.0.0` world: bindings, resource
//! types and the implementation of every import. Capabilities are checked
//! here; a missing one returns `error::denied` (the plugin can degrade).

mod interfaces;
use crate::runtime::{CallerDeadline, HostApi, MAX_TITLE, SettingsTarget, StoreData, clip};
use crate::sandbox;
use crate::types::{
    EditorContext, EventKind, HostError, HttpRequest, MAX_PICK_ITEMS, NotificationLevel, PickItem, ProcessChunk,
    ProcessCommand, Prompt, StatusItem, net_capability,
};
use ide_core::ipc_path::to_ipc;
use ide_extension::Capability;
pub use interfaces::connections::validate_loopback_port;
pub(crate) use interfaces::decorations::diagnostics_from_wit;
pub(crate) use interfaces::fs::too_much_to_write;
pub(crate) use interfaces::language_servers::{MAX_LSP_METHOD, MAX_LSP_PARAMS};
pub(crate) use interfaces::net::body_contains_secret_placeholder;
pub(crate) use interfaces::ui::{MAX_PICK_KEY, MAX_STATUS_TEXT, status_menu};
pub(crate) use interfaces::vcs::commit_draft_to_wit;
pub use interfaces::views::normalize_view_badge;
pub(crate) use interfaces::views::validate_ui_path;
pub(crate) use interfaces::workspace::{MAX_FIND, file_kind, file_stat, refresh_path, resolve_in_project_roots};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use wasmtime::component::Resource;

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        world: "plugin",
        path: "../../wit",
        imports: { default: trappable },
        with: {
            "openidea:plugin/workspace.project": super::ProjectRes,
            "openidea:plugin/fs.write-session": super::WriteSessionRes,
            "openidea:plugin/editor.text-editor": super::EditorRes,
            "openidea:plugin/invocation.invocation": super::InvocationRes,
            "openidea:plugin/tasks.task": super::TaskRes,
            "openidea:plugin/process.child": super::ChildRes,
            "openidea:plugin/ipc.connection": super::ConnectionRes,
            "openidea:plugin/net.websocket": super::WebSocketRes,
            "openidea:plugin/net.response-stream": super::ResponseStreamRes,
            "openidea:plugin/net.pending-response": super::PendingResponseRes,
            "openidea:plugin/auth.loopback": super::LoopbackRes,
        },
    });
}

/// The module of an export a plugin may leave out. Each is bound on its own and shares the types of [`bindings`].
macro_rules! optional_world {
    ($module:ident, $world:literal) => {
        pub(crate) mod $module {
            wasmtime::component::bindgen!({
                world: $world,
                path: "../../wit",
                imports: { default: trappable },
                with: {
                    "openidea:plugin/types": super::bindings::openidea::plugin::types,
                    "openidea:plugin/log": super::bindings::openidea::plugin::log,
                    "openidea:plugin/ui": super::bindings::openidea::plugin::ui,
                    "openidea:plugin/storage": super::bindings::openidea::plugin::storage,
                    "openidea:plugin/workspace": super::bindings::openidea::plugin::workspace,
                    "openidea:plugin/editor": super::bindings::openidea::plugin::editor,
                    "openidea:plugin/decorations": super::bindings::openidea::plugin::decorations,
                    "openidea:plugin/invocation": super::bindings::openidea::plugin::invocation,
                    "openidea:plugin/vcs": super::bindings::openidea::plugin::vcs,
                    "openidea:plugin/build": super::bindings::openidea::plugin::build,
                    "openidea:plugin/commit": super::bindings::openidea::plugin::commit,
                    "openidea:plugin/events": super::bindings::openidea::plugin::events,
                    "openidea:plugin/tasks": super::bindings::openidea::plugin::tasks,
                    "openidea:plugin/diagnostics": super::bindings::openidea::plugin::diagnostics,
                    "openidea:plugin/net": super::bindings::openidea::plugin::net,
                    "openidea:plugin/secrets": super::bindings::openidea::plugin::secrets,
                    "openidea:plugin/run": super::bindings::openidea::plugin::run,
                    "openidea:plugin/process": super::bindings::openidea::plugin::process,
                    "openidea:plugin/output": super::bindings::openidea::plugin::output,
                    "openidea:plugin/auth": super::bindings::openidea::plugin::auth,
                    "openidea:plugin/command-runner": super::bindings::openidea::plugin::command_runner,
                    "openidea:plugin/language-servers": super::bindings::openidea::plugin::language_servers,
                    "openidea:plugin/ipc": super::bindings::openidea::plugin::ipc,
                    "openidea:plugin/fs": super::bindings::openidea::plugin::fs,
                    "openidea:plugin/views": super::bindings::openidea::plugin::views,
                    "openidea:plugin/settings": super::bindings::openidea::plugin::settings,
                    "openidea:plugin/database": super::bindings::openidea::plugin::database,
                    "openidea:plugin/mcp": super::bindings::openidea::plugin::mcp,
                    "openidea:plugin/extensions": super::bindings::openidea::plugin::extensions,
                    "openidea:plugin/plugin-apis": super::bindings::openidea::plugin::plugin_apis,
                },
            });
        }
    };
}

// The optional `syntax-provider` export, bound on its own when present.
optional_world!(syntax_bindings, "plugin-syntax");

// The optional `hover-actions` export, bound on its own when present.
optional_world!(hover_actions_bindings, "plugin-hover-actions");

// The optional `completion-list-provider` export (API 1.16), bound on its own when present.
optional_world!(completion_list_bindings, "plugin-completion-list");

// The optional `inline-suggestions-provider` export (API 1.26), bound on its own when present.
optional_world!(inline_suggestions_bindings, "plugin-inline-suggestions");

// The optional `completion-resolve-provider` export (API 1.21), bound on its own when present.
optional_world!(completion_resolve_bindings, "plugin-completion-resolve");

// The optional `rename-provider` export (API 1.21), bound on its own when present.
optional_world!(rename_bindings, "plugin-rename");

// The optional `rename-policy-provider` export (API 1.27), bound on its own when present.
optional_world!(rename_policy_bindings, "plugin-rename-policy");

// The optional `providers` export.
optional_world!(providers_bindings, "plugin-providers");

// The optional `view-provider` export.
optional_world!(views_bindings, "plugin-views");

/// The optional deferred hover export, bound independently of the base world.
pub(crate) mod hover_append_bindings {
    wasmtime::component::bindgen!({
        world: "hover-append-exports",
        path: "../../wit",
    });
}

/// The optional editor tab title provider.
pub(crate) mod editor_tab_title_bindings {
    wasmtime::component::bindgen!({
        world: "editor-tab-title-exports",
        path: "../../wit",
    });
}

use bindings::openidea::plugin::{
    build, call_budget, commit, detail_types, diagnostics, editor, events, fs, invocation, ipc, log, net, process,
    secrets, settings, storage, tasks, types as wit, ui, vcs, views, workspace,
};

/// A project handle: its root and generation when borrowed.
pub struct ProjectRes {
    pub(crate) root: PathBuf,
    pub(crate) generation: u64,
}

/// A program a plugin started behind a handle (`process.start`); dropping the
/// handle ends it if it still runs.
pub struct ChildRes {
    id: u64,
    cap: Capability,
    host: std::sync::Arc<dyn crate::HostApi>,
}

/// A project-bound background WebSocket owned by this plugin instance.
/// Releasing the component resource closes the underlying transport.
pub struct WebSocketRes {
    id: u64,
    cap: Capability,
    host: std::sync::Arc<dyn crate::HostApi>,
}

impl Drop for WebSocketRes {
    fn drop(&mut self) {
        self.host.websocket_close(self.id);
    }
}

/// A response body still arriving, owned by this plugin instance. Releasing
/// the component resource closes the connection.
pub struct ResponseStreamRes {
    id: u64,
    cap: Capability,
    status: u16,
    headers: Vec<(String, String)>,
    host: std::sync::Arc<dyn crate::HostApi>,
}

impl Drop for ResponseStreamRes {
    fn drop(&mut self) {
        self.host.http_stream_close(self.id);
    }
}

/// A request started with `net.start`, owned by this plugin instance.
/// Releasing the component resource cancels it while it is in flight.
pub struct PendingResponseRes {
    id: u64,
    cap: Capability,
    state: PendingState,
    host: std::sync::Arc<dyn crate::HostApi>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingState {
    Running,
    Taken,
    Cancelled,
}

impl Drop for PendingResponseRes {
    fn drop(&mut self) {
        if self.state == PendingState::Running {
            self.host.fetch_cancel(self.id);
        }
    }
}

impl Drop for ChildRes {
    fn drop(&mut self) {
        self.host.release_process(self.id);
    }
}

/// The invoking window's focused editor.
pub struct EditorRes {
    ctx: EditorContext,
}

/// The current call's invocation (read from [`StoreData`]).
pub struct InvocationRes;

pub enum TaskRes {
    Call(u64),
    Detached { id: u64, host: std::sync::Arc<dyn crate::HostApi>, last_report: Option<Instant> },
}

impl Drop for TaskRes {
    fn drop(&mut self) {
        // Dropping the store after a trap also releases outstanding handles.
        if let Self::Detached { id, host, .. } = self {
            host.task_end(*id);
        }
    }
}

const MAX_EDITS: usize = 10_000;
const MAX_DIAGNOSTICS: usize = 5_000;
const MAX_REQUEST_BODY: usize = 8 << 20;
/// Upper bound for a whole `net.start` request, which outlives the call that started it.
const MAX_STARTED_REQUEST: Duration = Duration::from_secs(120);
/// Upper bound for a WebSocket handshake; the call's remaining time can make it shorter.
const WEBSOCKET_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ARGS: usize = 256;
const MAX_ARG_BYTES: usize = 4096;
const MAX_ENV: usize = 64;
const MAX_ENV_NAME: usize = 256;
const MAX_ENV_VALUE: usize = 4096;
/// Most output one `poll` / `wait` hands out, per stream.
const MAX_CHUNK: usize = 1 << 20;
/// Most text one `write` puts into a process's stdin.
const MAX_STDIN_BYTES: usize = 1 << 20;

type Fallible<T> = wasmtime::Result<Result<T, wit::Error>>;

pub(crate) fn to_wit(e: HostError) -> wit::Error {
    match e {
        HostError::Denied(c) => wit::Error::Denied(c),
        HostError::Stale => wit::Error::Stale,
        HostError::NotFound(m) => wit::Error::NotFound(m),
        HostError::Invalid(m) => wit::Error::Invalid(m),
        HostError::Cancelled => wit::Error::Cancelled,
        HostError::Failed(m) => wit::Error::Failed(m),
    }
}

fn notification_level(level: wit::NotificationLevel) -> NotificationLevel {
    match level {
        wit::NotificationLevel::Info => NotificationLevel::Info,
        wit::NotificationLevel::Warning => NotificationLevel::Warning,
        wit::NotificationLevel::Error => NotificationLevel::Error,
    }
}

/// A guest's `error` as text (`denied: net:example.com`, `stale`, …).
impl From<wit::Error> for crate::runtime::GuestError {
    fn from(e: wit::Error) -> Self {
        let clip = |m: String| clip(m, crate::runtime::MAX_TITLE * 16);
        match e {
            wit::Error::Denied(c) => Self::Denied(clip(c)),
            wit::Error::Stale => Self::Stale,
            wit::Error::NotFound(m) => Self::NotFound(clip(m)),
            wit::Error::Invalid(m) => Self::Invalid(clip(m)),
            wit::Error::Cancelled => Self::Cancelled,
            wit::Error::Failed(m) => Self::Failed(clip(m)),
        }
    }
}

fn pos(p: wit::Position) -> ide_core::Pos {
    ide_core::Pos::new(p.line, p.character)
}

fn range_to_wit(r: &ide_core::Range) -> wit::Range {
    wit::Range {
        start: wit::Position { line: r.start.line, character: r.start.col },
        end: wit::Position { line: r.end.line, character: r.end.col },
    }
}

impl StoreData {
    fn require(&self, cap: Capability) -> Result<(), wit::Error> {
        if self.granted.iter().any(|g| g.covers(&cap)) { Ok(()) } else { Err(wit::Error::Denied(cap.to_string())) }
    }

    /// A handle keeps working for as long as its owner holds it, except while the plugin
    /// answers another one: `cap`, which opened it, must then be one the API uses.
    fn require_handle(&self, cap: &Capability) -> Result<(), wit::Error> {
        let asked = matches!(cap, Capability::Net(_)) && self.granted.contains(&Capability::NetAsk);
        if self.answering && !asked { self.require(cap.clone()) } else { Ok(()) }
    }

    pub(crate) fn new_project(&mut self, root: PathBuf) -> wasmtime::Result<Resource<ProjectRes>> {
        let generation = self.host.project_generation(&root).unwrap_or(0);
        self.push(ProjectRes { root, generation })
    }

    pub(crate) fn drop_project(&mut self, res: Resource<ProjectRes>) {
        let _ = self.table.delete(res);
    }

    /// `path` as the real path an `fs.read:…` grant covers, or what the plugin
    /// should be told instead (`denied` naming the capability to declare).
    /// The private plugin-dir and the install directory are readable without a
    /// grant; writing still needs `fs.write` or the private dir.
    fn granted_file(&self, path: &str) -> Result<PathBuf, wit::Error> {
        let mut granted = self.granted.clone();
        granted.extend(self.builtin_read_roots());
        sandbox::resolve_granted(&granted, path).map_err(Into::into)
    }

    /// The real path of a script library: a file `fs` lets the plugin read, or one in the
    /// project at `root` under `project.read`.
    fn library_file(&self, root: &Path, path: &str) -> Result<PathBuf, wit::Error> {
        if !Path::new(path).is_absolute() {
            return Err(wit::Error::Invalid(format!("{path:?} is not an absolute path")));
        }
        let real = match self.granted_file(path) {
            Ok(real) => real,
            Err(denied) => match self.resolve_in_project(root, path) {
                Ok(real) => {
                    self.require(Capability::ProjectRead)?;
                    real
                }
                Err(e) if e.ends_with("no such file") => {
                    self.require(Capability::ProjectRead)?;
                    return Err(wit::Error::NotFound(e));
                }
                Err(_) => return Err(denied),
            },
        };
        match std::fs::metadata(&real) {
            Ok(meta) if meta.is_file() => Ok(real),
            Ok(_) => Err(wit::Error::Invalid(format!("{path}: not a file"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(wit::Error::NotFound(format!("{path}: no such file")))
            }
            Err(e) => Err(wit::Error::Failed(format!("{path}: {e}"))),
        }
    }

    /// The same for `fs.write:…`: a file that does not exist yet is resolved
    /// through the directory it would be created in.
    fn writable_file(&self, path: &str) -> Result<PathBuf, wit::Error> {
        let mut granted = self.granted.clone();
        if let Ok(dir) = self.host.plugin_dir() {
            granted.push(Capability::FsWrite(to_ipc(&dir)));
        }
        sandbox::resolve_writable(&granted, path).map_err(Into::into)
    }

    /// Private plugin-dir and install directory: readable without an `fs.read`
    /// grant; `editor.open` / `open-location` may use them without project.read.
    fn builtin_read_roots(&self) -> Vec<Capability> {
        let mut roots = Vec::new();
        if let Ok(dir) = self.host.plugin_dir() {
            roots.push(Capability::FsRead(to_ipc(&dir)));
        }
        if let Ok(dir) = self.host.install_dir() {
            roots.push(Capability::FsRead(to_ipc(&dir)));
        }
        roots
    }

    fn client(&self) -> Option<&str> {
        self.invocation.client.as_deref()
    }

    /// The window of a call that [`Self::require_window`] or its like let through.
    fn window(&self) -> wasmtime::Result<&str> {
        self.client().ok_or_else(|| wasmtime::Error::msg("this call has no window"))
    }

    fn push<T: Send + 'static>(&mut self, value: T) -> wasmtime::Result<Resource<T>> {
        Ok(self.table.push(value)?)
    }

    pub(crate) fn new_invocation(&mut self) -> wasmtime::Result<Resource<InvocationRes>> {
        self.push(InvocationRes)
    }

    pub(crate) fn drop_invocation(&mut self, res: Resource<InvocationRes>) {
        let _ = self.table.delete(res);
    }
}

impl wit::Host for StoreData {}

impl log::Host for StoreData {
    fn log(&mut self, level: wit::LogLevel, message: String) -> wasmtime::Result<()> {
        let id = &self.plugin_id;
        let message = clip(message, crate::runtime::MAX_TEXT);
        match level {
            wit::LogLevel::Trace => tracing::trace!(plugin = %id, "{message}"),
            wit::LogLevel::Debug => tracing::debug!(plugin = %id, "{message}"),
            wit::LogLevel::Info => tracing::info!(plugin = %id, "{message}"),
            wit::LogLevel::Warn => tracing::warn!(plugin = %id, "{message}"),
            wit::LogLevel::Error => tracing::error!(plugin = %id, "{message}"),
        }
        Ok(())
    }
}

impl StoreData {
    fn pick_path(&mut self, prompt: Prompt) -> Fallible<Option<String>> {
        let answer = self.ask(prompt);
        Ok(answer.and_then(|answer| {
            let path = answer.and_then(|items| items.into_iter().next());
            if let Some(path) = &path {
                validate_ui_path(path)?;
            }
            Ok(path)
        }))
    }

    /// Asks the user and waits; the wait doesn't count against the call's
    /// wall-clock budget.
    fn ask(&mut self, prompt: Prompt) -> Result<Option<Vec<String>>, wit::Error> {
        let client = match (&prompt, &self.action_prompt_client) {
            (
                Prompt::QuickPick { .. }
                | Prompt::Input { multiline: false, .. }
                | Prompt::Confirm { .. }
                | Prompt::Message { .. }
                | Prompt::ReadKey,
                Some(client),
            ) => Some(client.clone()),
            _ => {
                self.require_interactive()?;
                self.invocation.client.clone()
            }
        };
        let started = Instant::now();
        let answer = self.host.ask(client.as_deref(), prompt, &self.cancel.token());
        let waited = started.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        answer.map_err(to_wit)
    }

    /// The user's answer for a request to `host` under `net:ask`:
    /// `Some(_)` allows it (`true`: the host is remembered). `None` when
    /// nobody could be asked or the user refused. Commands and view actions pass
    /// their window; background and scheduled calls ask nobody, so only an
    /// already-allowed host connects there.
    fn ask_net(&mut self, host: &str) -> Result<Option<bool>, wit::Error> {
        let client = self.user_invoked.then(|| self.invocation.client.clone()).flatten();
        let subject = self.subject.clone();
        let started = Instant::now();
        let answer = self.host.net_ask(&subject, client.as_deref(), host, &self.cancel.token());
        // The wait doesn't count against the call's wall-clock budget.
        let waited = started.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        answer.map_err(to_wit)
    }

    fn pick_prompt(
        &mut self,
        title: String,
        items: Vec<ui::PickItem>,
        multiple: bool,
        anchor: Option<crate::PickAnchor>,
    ) -> Result<Option<Vec<String>>, wit::Error> {
        let items = Self::pick_items(items)?;
        self.ask(Prompt::QuickPick { title: clip(title, MAX_TITLE), items, multiple, anchor })
    }

    fn pick_items(items: Vec<ui::PickItem>) -> Result<Vec<PickItem>, wit::Error> {
        if items.len() > MAX_PICK_ITEMS {
            return Err(wit::Error::Invalid(format!("more than {MAX_PICK_ITEMS} items")));
        }
        if items.iter().any(|i| i.key.len() > MAX_PICK_KEY) {
            return Err(wit::Error::Invalid(format!("an item key is longer than {MAX_PICK_KEY} bytes")));
        }
        let items = items
            .into_iter()
            .map(|i| PickItem {
                key: i.key,
                label: clip(i.label, MAX_TITLE),
                description: i.description.map(|d| clip(d, 1024)),
            })
            .collect();
        Ok(items)
    }

    fn picker_step(&mut self, reply: Option<Result<crate::PickerPage, String>>) -> Result<ui::PickStep, wit::Error> {
        let Some(mut picker) = self.picker.take() else {
            return Err(wit::Error::Invalid("no picker is waiting for a reply".into()));
        };
        self.lookup_cancel = None;
        let start = Instant::now();
        let step = picker.next(reply);
        let waited = start.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        match step.map_err(to_wit)? {
            crate::PickerStep::Finished(keys) => Ok(ui::PickStep::Finished(keys)),
            crate::PickerStep::Search { text, cursor, cancel } => {
                self.picker = Some(picker);
                self.lookup_cancel = Some(cancel);
                Ok(ui::PickStep::Search(ui::PickQuery { text, cursor }))
            }
        }
    }

    fn io_cancel(&self) -> ide_core::CancellationToken {
        self.lookup_cancel.clone().unwrap_or_else(|| self.cancel.token())
    }

    /// A status item with its checked menu (`ui.set-status-item-menu`).
    fn status_item_with_menu(
        &self,
        item: ui::StatusItem,
        menu: Vec<ui::StatusMenuEntry>,
    ) -> Result<StatusItem, wit::Error> {
        let menu = status_menu(menu)?;
        self.host.check_status_menu(&menu).map_err(to_wit)?;
        Ok(StatusItem {
            text: clip(item.text, MAX_STATUS_TEXT),
            tooltip: item.tooltip.map(|t| clip(t, 1024)),
            command: item.command.map(|c| clip(c, 128)),
            menu,
        })
    }

    fn require_window(&self) -> Result<(), wit::Error> {
        self.require_interactive()?;
        self.require_client()
    }

    fn require_client(&self) -> Result<(), wit::Error> {
        if self.invocation.client.is_none() {
            return Err(wit::Error::Invalid("requires an invoking window".into()));
        }
        Ok(())
    }

    /// Non-modal UI presentation (revealing tool windows, opening content/log/diff tabs,
    /// locations, or terminals): allowed from commands/events and from MCP tool calls
    /// targeting an open project window.
    fn require_presentation_window(&self) -> Result<(), wit::Error> {
        if !self.interactive && !self.can_present {
            return Err(wit::Error::Invalid(
                "can only present UI from a command, event, or an MCP tool call in an open window".into(),
            ));
        }
        if self.invocation.client.is_none() {
            return Err(wit::Error::Invalid("requires an open project window".into()));
        }
        Ok(())
    }

    /// The one action a confirmed destructive MCP tool call may run: Run or Debug through this
    /// plugin's own executor (`src/features/plugins/executors.ts`).
    fn confirmed_own_executor(&self, action: &str) -> bool {
        self.in_mcp_call
            && self.invocation.confirmed_tool_call
            && action
                .strip_prefix("pluginExecutor.")
                .and_then(|rest| rest.strip_prefix(self.plugin_id.as_str()))
                .is_some_and(|rest| matches!(rest, ".run" | ".debug"))
    }

    /// APIs reserved for commands and events exclude code-action resolution.
    fn require_interactive(&self) -> Result<(), wit::Error> {
        if self.interactive {
            return Ok(());
        }
        Err(wit::Error::Invalid("can only ask the user from a command or event".into()))
    }
}

fn core_range(r: wit::Range) -> ide_core::Range {
    ide_core::Range::new(pos(r.start), pos(r.end))
}

impl StoreData {
    fn open_editor(&mut self, path: String, selection: Option<wit::Range>, as_text: bool) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let real = match self.openable_path(&path) {
            Ok(p) => p,
            Err(e) => return Ok(Err(e)),
        };
        Ok(self.host.editor_open(self.window()?, &real, selection.map(core_range), as_text).map_err(to_wit))
    }
    /// A `project` resource's path: inside the resource's root, or — for a
    /// project window group — inside any of its member roots (as the editor and
    /// LSP resolve them). When no root accepts the path, the resource root's own
    /// refusal is the error, as if there were no members.
    fn resolve_in_project(&self, root: &Path, path: &str) -> Result<PathBuf, String> {
        resolve_in_project_roots(self.host.as_ref(), root, path)
    }
    /// [`Self::resolve_in_project`] for a content write's destination.
    fn resolve_writable_in_project(&self, root: &Path, path: &str) -> Result<PathBuf, String> {
        sandbox::resolve_writable_in_root(root, path).or_else(|root_error| {
            sandbox::resolve_writable_in_roots(&self.host.member_roots(root), path).map_err(|_| root_error)
        })
    }
    /// A background document edit is the only plugin operation that changes an
    /// editor on behalf of a remote peer.  It therefore rejects links and IDE
    /// control directories instead of using the normal read resolver.
    fn resolve_background_document_in_project(&self, root: &Path, path: &str) -> Result<PathBuf, String> {
        sandbox::resolve_background_document_in_root(root, path).or_else(|root_error| {
            sandbox::resolve_background_document_in_roots(&self.host.member_roots(root), path).map_err(|_| root_error)
        })
    }
    /// Whether a `project` resource's path lands inside the resource's root or
    /// any member of its workspace group, without requiring it to exist.
    fn inside_project(&self, root: &Path, path: &str) -> Result<bool, String> {
        sandbox::inside_root(root, path)
            .or_else(|root_error| sandbox::inside_roots(&self.host.member_roots(root), path).map_err(|_| root_error))
    }
    fn decoration_path(&self, path: &str) -> Result<PathBuf, wit::Error> {
        if Path::new(path).is_absolute() {
            return Ok(PathBuf::from(path));
        }
        let root = self
            .invocation
            .workspace_root
            .as_ref()
            .ok_or_else(|| wit::Error::Invalid("relative decorations need an invoking project".into()))?;
        sandbox::resolve_in_root(root, path).map_err(wit::Error::Invalid)
    }
    fn openable_path(&self, path: &str) -> Result<PathBuf, wit::Error> {
        if let Ok(real) = sandbox::resolve_granted(&self.builtin_read_roots(), path) {
            return Ok(real);
        }
        self.require(Capability::ProjectRead)?;
        let root = self
            .invocation
            .workspace_root
            .as_ref()
            .ok_or_else(|| wit::Error::Invalid("no project is open in this window".into()))?;
        sandbox::resolve_in_root(root, path).map_err(wit::Error::Invalid)
    }
}

impl detail_types::Host for StoreData {}

impl call_budget::Host for StoreData {
    fn remaining(&mut self) -> wasmtime::Result<call_budget::Budget> {
        Ok(call_budget_at(self.caller_deadline, self.deadline, Instant::now()))
    }
}

fn call_budget_at(caller: CallerDeadline, deadline: Instant, now: Instant) -> call_budget::Budget {
    let ms = |at: Instant| u32::try_from(at.saturating_duration_since(now).as_millis()).unwrap_or(u32::MAX);
    let interrupt = match caller {
        CallerDeadline::Bounded(at) => deadline.min(at),
        _ => deadline,
    };
    call_budget::Budget { answer_ms: caller.answer_by().map(ms), interrupt_ms: ms(interrupt) }
}

#[test]
fn soft_deadlines_count_queue_time_and_expire_without_cutting_execution_short() {
    let queued = Instant::now();
    let caller = CallerDeadline::Soft(queued + Duration::from_millis(50));
    let started = queued + Duration::from_millis(40);
    let deadline = started + Duration::from_millis(500);
    let entry = call_budget_at(caller, deadline, started);
    assert_eq!((entry.answer_ms, entry.interrupt_ms), (Some(10), 500));
    let late = call_budget_at(caller, deadline, started + Duration::from_millis(11));
    assert_eq!((late.answer_ms, late.interrupt_ms), (Some(0), 489));
    let expired = call_budget_at(caller, deadline, deadline + Duration::from_millis(1));
    assert_eq!((expired.answer_ms, expired.interrupt_ms), (Some(0), 0));
    let long = call_budget_at(CallerDeadline::None, started + Duration::from_secs(5_000_000), started);
    assert_eq!((long.answer_ms, long.interrupt_ms), (None, u32::MAX));
}

/// Headroom reserved before `StoreData::deadline` so a timed-out host subprocess
/// or HTTP request can unwind as a recoverable `wit::Error` in guest code instead
/// of immediately tripping the Wasm epoch trap on re-entry.
const HOST_IO_UNWIND_GRACE: Duration = Duration::from_millis(250);

/// How long a window may take to compare two revisions.
const COMPARISON_TIMEOUT: Duration = Duration::from_secs(30);

impl StoreData {
    /// Lets the running call reach `from` plus the background budget (the
    /// longer of it and what was left), so a task that keeps saying it is alive
    /// isn't cut off at the first deadline.
    fn renew_background(&mut self, from: Instant) {
        let extended = from + self.limits.background;
        if extended > self.deadline {
            self.deadline = extended;
            self.timeout = self.limits.background;
        }
        let scale = (self.limits.background.as_millis() / self.limits.timeout.as_millis().max(1)).max(1) as u64;
        self.active_fuel = self.limits.fuel.saturating_mul(scale);
    }

    /// What is left of the running call's wall-clock budget (host operations
    /// can't be interrupted by the epoch callback, so they get this as timeout).
    fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// Budget handed to a blocking host I/O call (`process.run`, `net.fetch`),
    /// leaving room before `self.deadline` when possible so a timed-out I/O call
    /// returns `Err` to the guest instead of trapping the Wasm instance.
    fn io_timeout(&self) -> Duration {
        let rem = self.remaining();
        if !self.host_io_grace_used && rem > HOST_IO_UNWIND_GRACE * 2 { rem - HOST_IO_UNWIND_GRACE } else { rem }
    }

    /// Grants at most one short unwind window per call when a blocking host I/O
    /// call failed at or near `self.deadline` without caller cancellation. An
    /// error well before the deadline leaves the window for a later call.
    fn grant_io_error_grace(&mut self) {
        if self.host_io_grace_used || self.cancel.is_set() {
            return;
        }
        let min_deadline = Instant::now() + HOST_IO_UNWIND_GRACE;
        if min_deadline > self.deadline {
            self.deadline = min_deadline;
            self.host_io_grace_used = true;
        }
    }
}

impl StoreData {
    /// The host request for `req` once its grants (asking under `net:ask`),
    /// secrets and body size are checked: shared by `fetch`, `fetch-stream` and
    /// `start`. Its timeout is at most `cap`, or the call's remaining budget.
    fn net_request(&mut self, req: net::Request, cap: Option<Duration>) -> Result<HttpRequest, wit::Error> {
        let capability = net_capability(&req.url).map_err(wit::Error::Invalid)?;
        let mut grants = self.granted.clone();
        if let Err(e) = self.require(capability.clone()) {
            // `net:ask`: an HTTPS (or loopback) host the manifest does not list
            // may ask the user — commands and view actions from a window only. Plain
            // HTTP elsewhere always needs `net.http:<host>`.
            let askable =
                matches!(&capability, Capability::Net(_)) && self.granted.iter().any(|g| g.covers(&Capability::NetAsk));
            let allowed = match &capability {
                // A cancelled or failed question is not a refusal.
                Capability::Net(host) if askable => self.ask_net(host)?.is_some(),
                _ => false,
            };
            if !allowed {
                return Err(e);
            }
            grants.push(capability.clone());
        }
        if req.body.as_ref().is_some_and(|b| b.len() > MAX_REQUEST_BODY) {
            return Err(wit::Error::Invalid("request body larger than 8 MiB".into()));
        }
        if req.headers.iter().any(|h| h.value.contains("{{secret:"))
            || (self.host.require_api("net.request body secrets", 23).is_ok()
                && body_contains_secret_placeholder(req.body.as_deref()))
        {
            self.require(Capability::Secrets)?;
        }
        let wanted = Duration::from_millis(u64::from(req.timeout_ms.unwrap_or(30_000)));
        Ok(HttpRequest {
            method: req.method,
            url: req.url,
            headers: req.headers.into_iter().map(|h| (h.name, h.value)).collect(),
            body: req.body,
            timeout: wanted.min(cap.unwrap_or_else(|| self.io_timeout())),
            grants,
        })
    }
}

impl StoreData {
    fn with_process_review<T>(&mut self, call: impl FnOnce(&Self, Option<&crate::ProcessReview<'_>>) -> T) -> T {
        let Some(client) = self.invocation.client.as_deref().filter(|_| self.user_invoked && self.interactive) else {
            return call(self, None);
        };
        let review = crate::ProcessReview {
            subject: &self.subject,
            client,
            cancel: &self.cancel.token(),
            waited: Default::default(),
        };
        let result = call(self, Some(&review));
        // User decision time is outside the command budget, just like approve-program.
        self.deadline += review.waited.get();
        self.call_started += review.waited.get();
        result
    }

    /// The `command` of `process.run-command` / `process.start`, checked: the
    /// program is the one the user approved, the sizes stay in the limits.
    fn command(&self, cmd: process::Command) -> Result<ProcessCommand, wit::Error> {
        self.require(Capability::Process(cmd.program.clone()))?;
        if cmd.args.len() > MAX_ARGS || cmd.args.iter().any(|a| a.len() > MAX_ARG_BYTES) {
            return Err(wit::Error::Invalid(format!("at most {MAX_ARGS} arguments of at most {MAX_ARG_BYTES} bytes")));
        }
        if cmd.env.len() > MAX_ENV {
            return Err(wit::Error::Invalid(format!("at most {MAX_ENV} environment variables")));
        }
        for (name, value) in &cmd.env {
            if name.is_empty() || name.len() > MAX_ENV_NAME || name.contains(['=', '\0']) {
                return Err(wit::Error::Invalid(format!("{name:?} is not an environment variable name")));
            }
            if ide_extension::is_code_injection_env(name) {
                return Err(wit::Error::Invalid(format!("{name:?} cannot be set by a plugin")));
            }
            if value.len() > MAX_ENV_VALUE || value.contains('\0') {
                return Err(wit::Error::Invalid(format!("the value of {name:?} is too long or holds a NUL")));
            }
        }
        Ok(ProcessCommand {
            program: cmd.program,
            args: cmd.args,
            env: cmd.env,
            approval_root: self.invocation.workspace_root.clone(),
        })
    }

    /// The project a call runs in, when it named one.
    fn cwd_of(&self, cwd: Option<Resource<ProjectRes>>) -> wasmtime::Result<Option<PathBuf>> {
        Ok(match &cwd {
            Some(p) => Some(self.table.get(p)?.root.clone()),
            None => None,
        })
    }
}

impl StoreData {
    fn request_revision_comparison(&mut self, comparison: views::RevisionComparison) -> Fallible<()> {
        if let Err(e) = self.require_window().and_then(|()| self.require(Capability::VcsRead)) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("views.open-revision-comparison", 21) {
            return Ok(Err(to_wit(e)));
        }
        // Git's time, which the plugin can't make shorter, doesn't count against the call's budget.
        let started = Instant::now();
        let opened = self
            .host
            .open_revision_comparison(
                &self.invocation,
                crate::RevisionComparison {
                    repository: comparison.repository,
                    left: comparison.left,
                    right: comparison.right,
                    left_label: comparison.left_label,
                    right_label: comparison.right_label,
                },
                &self.cancel.token(),
                COMPARISON_TIMEOUT,
            )
            .map_err(to_wit);
        let waited = started.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        Ok(opened)
    }

    fn open_keyed_terminal(
        &mut self,
        key: String,
        title: String,
        cmd: process::Command,
        cwd: Option<String>,
    ) -> Fallible<String> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let cmd = match self.command(cmd) {
            Ok(cmd) => cmd,
            Err(e) => return Ok(Err(e)),
        };
        Ok(self
            .with_process_review(|s, review| {
                s.host.open_terminal_session(
                    s.window()?,
                    key,
                    title,
                    cmd,
                    cwd,
                    &s.cancel.token(),
                    s.remaining(),
                    review,
                )
            })
            .map_err(to_wit))
    }
}

impl StoreData {
    fn open_settings(&mut self, target: SettingsTarget) -> Fallible<()> {
        if let Err(e) = self.require_interactive() {
            return Ok(Err(e));
        }
        let client = self.invocation.client.clone();
        Ok(self.host.open_settings(client.as_deref(), target).map_err(to_wit))
    }
}

impl views_bindings::openidea::plugin::view_types::Host for StoreData {}

/// A refused `fs` call as the plugin sees it: `denied` carries the capability
/// string, so the plugin can say exactly what its manifest lacks.
impl From<sandbox::Refusal> for wit::Error {
    fn from(refusal: sandbox::Refusal) -> Self {
        match refusal {
            sandbox::Refusal::Denied(cap) => Self::Denied(cap),
            sandbox::Refusal::Invalid(message) => Self::Invalid(message),
            sandbox::Refusal::NotFound(message) => Self::NotFound(message),
        }
    }
}

/// Retain the guest paths to recheck their grants and detect symlink changes at commit.
pub struct WriteSessionRes {
    source: String,
    target: String,
    session: Option<crate::write_session::Session>,
}

impl StoreData {
    pub(crate) fn discard_write_sessions(&mut self) {
        for (_, value) in self.table.iter_mut() {
            if let Some(resource) = value.downcast_mut::<WriteSessionRes>() {
                resource.session = None;
            }
        }
    }

    fn write_check(&self) -> impl Fn() -> Result<(), HostError> + use<> {
        let cancel = self.io_cancel();
        let lifecycle = self.cancel.clone();
        let mut deadline = self.deadline;
        if let CallerDeadline::Bounded(at) = self.caller_deadline {
            deadline = deadline.min(at);
        }
        move || {
            if lifecycle.writes_stopped() || cancel.is_cancelled() || Instant::now() >= deadline {
                Err(HostError::Cancelled)
            } else {
                Ok(())
            }
        }
    }

    fn write_step(
        &mut self,
        handle: Resource<WriteSessionRes>,
        op: impl FnOnce(&mut crate::write_session::Session) -> Result<(), HostError>,
    ) -> Fallible<()> {
        let slot = &mut self.table.get_mut(&handle)?.session;
        let Some(session) = slot else {
            return Ok(Err(wit::Error::Invalid("write session already failed".into())));
        };
        let result = op(session);
        if result.is_err() {
            *slot = None;
        }
        Ok(result.map_err(to_wit))
    }
}

pub(crate) mod indexing_bindings {
    wasmtime::component::bindgen!({
        world: "indexing", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}

/// The optional `detail-provider` export.
pub(crate) mod details_bindings {
    wasmtime::component::bindgen!({
        world: "details", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/workspace": super::bindings::openidea::plugin::workspace,
            "openidea:plugin/editor": super::bindings::openidea::plugin::editor,
            "openidea:plugin/invocation": super::bindings::openidea::plugin::invocation,
        },
    });
}

/// The optional `commit-checker` export.
pub(crate) mod commit_checks_bindings {
    wasmtime::component::bindgen!({
        world: "commit-checks", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/workspace": super::bindings::openidea::plugin::workspace,
            "openidea:plugin/editor": super::bindings::openidea::plugin::editor,
            "openidea:plugin/invocation": super::bindings::openidea::plugin::invocation,
            "openidea:plugin/commit": super::bindings::openidea::plugin::commit,
        },
    });
}

pub(crate) mod semantic_bindings {
    wasmtime::component::bindgen!({
        world: "semantic-tokens", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}

pub(crate) mod hover_bindings {
    wasmtime::component::bindgen!({
        world: "hover", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}

pub(crate) mod inlay_bindings {
    wasmtime::component::bindgen!({
        world: "inlay-hints", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}

pub(crate) mod syntax_decoration_bindings {
    wasmtime::component::bindgen!({
        world: "syntax-decorations", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}

pub(crate) mod endpoints_bindings {
    wasmtime::component::bindgen!({
        world: "endpoints", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/workspace": super::bindings::openidea::plugin::workspace,
            "openidea:plugin/editor": super::bindings::openidea::plugin::editor,
            "openidea:plugin/invocation": super::bindings::openidea::plugin::invocation,
        },
    });
}

pub(crate) mod search_bindings {
    wasmtime::component::bindgen!({
        world: "search", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/workspace": super::bindings::openidea::plugin::workspace,
            "openidea:plugin/editor": super::bindings::openidea::plugin::editor,
            "openidea:plugin/invocation": super::bindings::openidea::plugin::invocation,
        },
    });
}

pub(crate) mod project_view_bindings {
    wasmtime::component::bindgen!({
        world: "project-view-exports", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/workspace": super::bindings::openidea::plugin::workspace,
            "openidea:plugin/editor": super::bindings::openidea::plugin::editor,
            "openidea:plugin/invocation": super::bindings::openidea::plugin::invocation,
            "openidea:plugin/project-view-types": super::bindings::openidea::plugin::project_view_types,
        },
    });
}

/// The optional `file-actions` export.
pub(crate) mod file_actions_bindings {
    wasmtime::component::bindgen!({
        world: "file-actions-provider", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}

impl StoreData {
    fn register_plugin_run_target(
        &mut self,
        project: Resource<ProjectRes>,
        target: crate::PluginRunTarget,
    ) -> Fallible<()> {
        if let Err(e) = self.require(Capability::Process(target.program.clone())) {
            return Ok(Err(e));
        }
        let res = self.table.get(&project)?;
        let root = res.root.clone();
        // Components built for API 1.18 or later have a registration from an outdated
        // handle refused; older ones keep registering whatever the generation.
        let generation = self.host.require_api("project.generation", 18).is_ok().then_some(res.generation);
        Ok(self.host.register_run_target(&root, target, generation).map_err(to_wit))
    }
}

pub(crate) mod run_configurations_bindings {
    wasmtime::component::bindgen!({ world: "configurations-provider", path: "../../wit" });
}
pub(crate) mod launch_configurations_bindings {
    wasmtime::component::bindgen!({ world: "launch-configurations-provider", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}
pub(crate) mod execution_configurations_bindings {
    wasmtime::component::bindgen!({ world: "execution-configurations-provider", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/run": super::bindings::openidea::plugin::run,
        },
    });
}
pub(crate) mod test_results_bindings {
    wasmtime::component::bindgen!({ world: "test-results-provider", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}

pub(crate) mod diagnostics_bindings {
    wasmtime::component::bindgen!({
        world: "editor-diagnostics", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/diagnostics": super::bindings::openidea::plugin::diagnostics,
        },
    });
}

/// An IPC connection owned by this plugin instance.
pub struct ConnectionRes {
    id: u64,
    cap: Capability,
    host: std::sync::Arc<dyn crate::HostApi>,
}
impl Drop for ConnectionRes {
    fn drop(&mut self) {
        self.host.ipc_close(self.id);
    }
}
/// A desktop OAuth listener; its URI remains available after the one-shot wait.
pub struct LoopbackRes {
    id: u64,
    uri: String,
    host: std::sync::Arc<dyn crate::HostApi>,
}
impl Drop for LoopbackRes {
    fn drop(&mut self) {
        self.host.close_loopback(self.id);
    }
}
impl StoreData {
    /// Shared by `set` and `set-markdown`: both replace the same set-id namespace.
    fn replace_decorations(&mut self, path: String, set_id: String, items: Vec<crate::Decoration>) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        if items.len() > 10_000 {
            return Ok(Err(wit::Error::Invalid("at most 10000 decorations per file".into())));
        }
        let real = match self.decoration_path(&path) {
            Ok(real) => real,
            Err(e) => return Ok(Err(e)),
        };
        Ok(self.host.decorations(Some(&real), &set_id, items).map_err(to_wit))
    }
}

pub(crate) mod language_features_bindings {
    wasmtime::component::bindgen!({ world: "editor-language-features", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}
pub(crate) mod injections_bindings {
    wasmtime::component::bindgen!({ world: "language-injections", path: "../../wit",
        with: { "openidea:plugin/types": super::bindings::openidea::plugin::types },
    });
}

impl StoreData {
    fn lsp_call(
        &mut self,
        project: Resource<ProjectRes>,
        server: String,
        method: String,
        params: Option<String>,
        notify: bool,
    ) -> Fallible<String> {
        if let Err(e) = self.require(Capability::Lsp(server.clone())) {
            return Ok(Err(e));
        }
        if method.len() > MAX_LSP_METHOD || params.as_ref().is_some_and(|p| p.len() > MAX_LSP_PARAMS) {
            return Ok(Err(wit::Error::Invalid("method exceeds 256 bytes or params exceed 1 MiB".into())));
        }
        let root = self.table.get(&project)?.root.clone();
        let token = self.cancel.token();
        let timeout = self.io_timeout();
        let outcome = self.host.lsp_request(&root, &server, &method, params, notify, &token, timeout);
        if outcome.is_err() {
            self.grant_io_error_grace();
        }
        Ok(outcome.map_err(to_wit))
    }
}

pub(crate) mod visibility_bindings {
    wasmtime::component::bindgen!({ world: "mcp-visibility", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/invocation": super::bindings::openidea::plugin::invocation,
        },
    });
}

pub(crate) mod mcp_bindings {
    wasmtime::component::bindgen!({ world: "mcp-tools", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/invocation": super::bindings::openidea::plugin::invocation,
        },
    });
}

/// The optional `api-provider` export (API 1.27).
pub(crate) mod api_provider_bindings {
    wasmtime::component::bindgen!({ world: "api-provider-exports", path: "../../wit",
        with: {
            "openidea:plugin/types": super::bindings::openidea::plugin::types,
            "openidea:plugin/workspace": super::bindings::openidea::plugin::workspace,
        },
    });
}

/// Optional API 1.5 run-target launch validation.
/// The optional `run-anything-provider` export (API 1.18), bound on its own when present.
pub(crate) mod run_anything_bindings {
    wasmtime::component::bindgen!({ world: "run-anything-exports", path: "../../wit" });
}

/// The optional `run-configuration-completion` export (API 1.18), bound on its own when present.
pub(crate) mod run_config_completion_bindings {
    wasmtime::component::bindgen!({ world: "run-configuration-completion-exports", path: "../../wit" });
}

pub(crate) mod run_target_validation_bindings {
    wasmtime::component::bindgen!({ world: "run-target-validator", path: "../../wit" });
}
