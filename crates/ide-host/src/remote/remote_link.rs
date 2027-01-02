//! The client side of [`crate::rpc`]: a [`Host`](crate::Host) of a window whose project lives on
//! another machine carries a [`RemoteLink`], and every `#[command]` called on that host is sent to
//! the project's `openidea-server` instead of running here.
//!
//! Such a host never opens a project itself, so code that bypasses the commands finds none; it
//! cannot fall back to a local folder with the same path.

use crate::ops::Channel;
use crate::rpc::{self, ChannelMessage, EventMessage, Invoke, ServerInfo};
use ide_core::{IdeError, IdeResult, SharedSink};
use ide_jsonrpc::{Handler, Peer};
use parking_lot::{Mutex, RwLock};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// The window every client opens its project in: a reconnect, from any window, finds the
/// project, its unsaved documents and its terminals again.
pub const SERVER_WINDOW: &str = "main";

/// How long a thread that has no runtime (the UI's) waits for a command that isn't async.
const UI_WAIT: Duration = Duration::from_secs(5);
const STOP_WAIT: Duration = Duration::from_secs(10);
const HELLO_WAIT: Duration = Duration::from_secs(30);

/// The host itself waits up to 40 s for a language server that starts or is busy (`ide-lsp`'s START_WAIT and
/// LONG_TIMEOUT): only a silent host takes longer.
const READ_WAIT: Duration = Duration::from_secs(60);

/// Read-only editor requests the user is waiting on. Saves, edits, version control, runs and long searches have no
/// limit: giving up on one would not prove that the server stopped.
const INTERACTIVE_READS: &[&str] = &[
    "lsp_completion",
    "lsp_document_highlights",
    "lsp_goto",
    "lsp_goto_implementation",
    "lsp_gotos",
    "lsp_hover",
    "lsp_hover_append",
    "lsp_implementation_locations",
    "lsp_implementations",
    "lsp_inline_completion",
    "lsp_mouse_hover",
    "lsp_resolve_completion",
    "lsp_signature_help",
    "lsp_signature_info",
    "lsp_snapshot_completion",
    "lsp_source_definition",
    "web_goto",
];

type Receiver = Arc<dyn Fn(Value) + Send + Sync>;
type Queued = Pin<Box<dyn Future<Output = ()> + Send>>;

/// What a connection reports besides the project's events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkEvent {
    /// Another client attached to the project; this one must not reconnect by itself.
    TakenOver,
    /// The connection is gone; every command fails until [`RemoteLink::attach`].
    Closed,
}

/// Decides, before every command, whether this machine still trusts the remote project.
pub type Authorize = Box<dyn Fn() -> IdeResult<()> + Send + Sync>;

pub struct RemoteLink {
    peer: RwLock<Option<(u64, Peer)>>,
    generation: AtomicU64,
    channels: Mutex<HashMap<u64, Receiver>>,
    next_channel: AtomicU64,
    /// Commands nobody waits for, sent one after another: the server runs requests concurrently.
    queue: tokio::sync::mpsc::UnboundedSender<Queued>,
    runtime: tokio::runtime::Handle,
    authorize: Authorize,
    sink: SharedSink,
    on_event: Box<dyn Fn(LinkEvent) + Send + Sync>,
    /// The project's folder over there, once it was opened.
    root: RwLock<Option<PathBuf>>,
    instance: RwLock<String>,
    /// Whether the window joins paths with `\`, see [`Call::path`].
    from_windows: AtomicBool,
}

impl RemoteLink {
    pub fn root(&self) -> Option<PathBuf> {
        self.root.read().clone()
    }

    /// The server of the latest connection, see [`ServerInfo::instance`]; empty when it did not say.
    pub fn instance(&self) -> String {
        self.instance.read().clone()
    }

    pub fn set_root(&self, root: PathBuf) {
        *self.root.write() = Some(root);
    }

    /// Spells paths as the link of a Windows window does, for the tests of other systems.
    #[doc(hidden)]
    pub fn spell_as_on_windows(&self) {
        self.from_windows.store(true, Ordering::Relaxed);
    }

    /// A link without a connection. `sink` gets the project's events, in order.
    pub fn new(
        runtime: tokio::runtime::Handle,
        authorize: Authorize,
        sink: SharedSink,
        on_event: impl Fn(LinkEvent) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let (queue, mut queued) = tokio::sync::mpsc::unbounded_channel::<Queued>();
        runtime.spawn(async move {
            while let Some(next) = queued.recv().await {
                next.await;
            }
        });
        Arc::new(Self {
            root: RwLock::default(),
            instance: RwLock::default(),
            from_windows: AtomicBool::new(cfg!(windows)),
            peer: RwLock::default(),
            generation: AtomicU64::new(0),
            channels: Mutex::default(),
            next_channel: AtomicU64::new(1),
            queue,
            runtime,
            authorize,
            sink,
            on_event: Box::new(on_event),
        })
    }

    /// Connects through the peer `start` makes and checks the server speaks this protocol. The
    /// link is usable once this returns; an earlier connection is dropped.
    pub async fn attach(
        self: &Arc<Self>,
        start: impl FnOnce(Arc<dyn Handler>) -> IdeResult<Peer>,
    ) -> IdeResult<ServerInfo> {
        (self.authorize)()?;
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.drop_peer(None);
        let peer = start(Arc::new(Client { link: Arc::downgrade(self), generation }))?;
        let hello = peer.request("initialize", json!({"version": rpc::PROTOCOL_VERSION}), None);
        let info: ServerInfo = tokio::time::timeout(HELLO_WAIT, hello)
            .await
            .map_err(|_| IdeError::unavailable("The remote server did not start in 30 seconds."))?
            .map_err(rpc::error_from_reply)?;
        if info.protocol != rpc::PROTOCOL_VERSION {
            return Err(IdeError::unavailable(format!(
                "Remote server protocol {} is incompatible with {}.",
                info.protocol,
                rpc::PROTOCOL_VERSION
            )));
        }
        {
            let mut slot = self.peer.write();
            if self.generation.load(Ordering::Acquire) != generation {
                peer.kill();
                return Err(IdeError::new(ide_core::error::ErrorKind::Cancelled, "Another connection was started."));
            }
            *slot = Some((generation, peer.clone()));
            *self.instance.write() = info.instance.clone();
        }
        let link = Arc::downgrade(self);
        tokio::spawn(async move {
            peer.closed().await;
            if let Some(link) = link.upgrade()
                && link.drop_peer(Some(generation))
            {
                (link.on_event)(LinkEvent::Closed);
            }
        });
        Ok(info)
    }

    /// Drops the connection for good (or until the next [`attach`](Self::attach)); reports nothing.
    pub fn disconnect(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.drop_peer(None);
    }

    /// Ends the server with its terminals, runs and agents, then the connection.
    pub async fn stop_server(&self) -> IdeResult<()> {
        let peer = self.peer.read().as_ref().map(|(_, p)| p.clone());
        let peer = peer.ok_or_else(|| IdeError::unavailable("The remote project is not connected."))?;
        let asked = peer.request::<_, Value>("shutdown", Value::Null, None);
        tokio::time::timeout(STOP_WAIT, asked)
            .await
            .map_err(|_| IdeError::unavailable("The remote server did not answer."))?
            .map_err(rpc::error_from_reply)?;
        self.disconnect();
        Ok(())
    }

    pub fn connected(&self) -> bool {
        self.peer.read().is_some()
    }

    /// Whether this machine still trusts the project.
    pub fn authorize(&self) -> IdeResult<()> {
        (self.authorize)()
    }

    fn drop_peer(&self, only: Option<u64>) -> bool {
        let mut slot = self.peer.write();
        if only.is_some_and(|g| slot.as_ref().is_none_or(|(current, _)| *current != g)) {
            return false;
        }
        let Some((_, peer)) = slot.take() else { return false };
        drop(slot);
        peer.kill();
        // Their values came through this connection.
        self.channels.lock().clear();
        true
    }

    /// Starts building the command `name`.
    pub fn call(self: &Arc<Self>, name: &'static str) -> Call {
        Call { link: self.clone(), name, args: Map::new(), channels: Vec::new(), error: None }
    }

    async fn request<T: DeserializeOwned>(&self, name: &str, args: Value) -> IdeResult<T> {
        (self.authorize)()?;
        let peer = self
            .peer
            .read()
            .as_ref()
            .map(|(_, p)| p.clone())
            .ok_or_else(|| IdeError::unavailable("The remote project is not connected."))?;
        let call = Invoke { window: SERVER_WINDOW.into(), cmd: name.into(), args };
        let reply = peer.request("invoke", call, None);
        if !INTERACTIVE_READS.contains(&name) {
            return reply.await.map_err(rpc::error_from_reply);
        }
        tokio::time::timeout(READ_WAIT, reply)
            .await
            .map_err(|_| {
                let kind = ide_core::error::ErrorKind::TimedOut;
                IdeError::new(kind, "The remote host did not respond. Try again.")
            })?
            .map_err(rpc::error_from_reply)
    }
}

impl Drop for RemoteLink {
    fn drop(&mut self) {
        self.drop_peer(None);
    }
}

/// One command on its way to the server. The first argument that cannot be sent fails the call.
pub struct Call {
    link: Arc<RemoteLink>,
    name: &'static str,
    args: Map<String, Value>,
    channels: Vec<u64>,
    error: Option<IdeError>,
}

/// `path` as a server reads it, when it was made on Windows (`from_windows`): `\` becomes `/`, a verbatim prefix
/// (`\\?\`) goes, and a drive letter is a capital, as in `ide_core::ipc_path::to_ipc`. A path made elsewhere is left
/// alone: there `\` is part of a name.
fn spelled_for_server(path: &str, from_windows: bool) -> String {
    if !from_windows {
        return path.to_owned();
    }
    let path = match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
    };
    let mut spelled = path.replace('\\', "/");
    if spelled.as_bytes().get(1) == Some(&b':') {
        spelled[..1].make_ascii_uppercase();
    }
    spelled
}

/// What [`Call::path`] takes. `None`: a path that isn't Unicode.
pub trait PathArgument {
    type Spelled: Serialize;
    fn spelled(&self, from_windows: bool) -> Option<Self::Spelled>;
}

impl PathArgument for Path {
    type Spelled = String;
    fn spelled(&self, from_windows: bool) -> Option<String> {
        Some(spelled_for_server(self.to_str()?, from_windows))
    }
}

impl PathArgument for PathBuf {
    type Spelled = String;
    fn spelled(&self, from_windows: bool) -> Option<String> {
        self.as_path().spelled(from_windows)
    }
}

impl PathArgument for Option<PathBuf> {
    type Spelled = Option<String>;
    fn spelled(&self, from_windows: bool) -> Option<Option<String>> {
        match self {
            Some(path) => path.spelled(from_windows).map(Some),
            None => Some(None),
        }
    }
}

impl PathArgument for Vec<PathBuf> {
    type Spelled = Vec<String>;
    fn spelled(&self, from_windows: bool) -> Option<Vec<String>> {
        self.iter().map(|path| path.spelled(from_windows)).collect()
    }
}

impl Call {
    pub fn arg<T: Serialize + ?Sized>(&mut self, key: &str, value: &T) {
        match serde_json::to_value(value) {
            Ok(value) => drop(self.args.insert(key.to_owned(), value)),
            Err(e) => {
                self.error.get_or_insert_with(|| IdeError::invalid(format!("argument {key}: {e}")));
            }
        }
    }

    /// A path argument (`Path`, `PathBuf`, `Option<PathBuf>`, `Vec<PathBuf>`), spelled with `/` when this is Windows: the UI
    /// joins paths of the server with this system's separator, and `/home/me/app\shop` is one file name on Linux.
    pub fn path<P: PathArgument + Serialize + ?Sized>(&mut self, key: &str, value: &P) {
        match value.spelled(self.link.from_windows.load(Ordering::Relaxed)) {
            Some(spelled) => self.arg(key, &spelled),
            // Not Unicode: serde says so, as it did.
            None => self.arg(key, value),
        }
    }

    /// A streaming argument: what the server sends for it goes to `channel`.
    pub fn channel<T: DeserializeOwned + 'static>(&mut self, key: &str, channel: Channel<T>) {
        let id = self.link.next_channel.fetch_add(1, Ordering::Relaxed);
        let name = self.name;
        let receive = move |value| match serde_json::from_value(value) {
            Ok(value) => drop(channel.send(value)),
            Err(e) => tracing::warn!("{name}: streamed value: {e}"),
        };
        self.link.channels.lock().insert(id, Arc::new(receive));
        self.channels.push(id);
        self.args.insert(key.to_owned(), json!({"$channel": id}));
    }

    pub async fn send<T: DeserializeOwned>(self) -> IdeResult<T> {
        if let Some(e) = self.error {
            return Err(e);
        }
        let reply = self.link.request(self.name, Value::Object(self.args)).await;
        if reply.is_err() {
            // A refused command streams nothing.
            let mut channels = self.link.channels.lock();
            self.channels.iter().for_each(|id| drop(channels.remove(id)));
        }
        reply
    }

    /// [`send`](Self::send) for a command that isn't async. A thread of the runtime waits as long
    /// as it takes; the UI's gives up after [`UI_WAIT`].
    pub fn wait<T: DeserializeOwned + Send + 'static>(self) -> IdeResult<T> {
        let name = self.name;
        let runtime = self.link.runtime.clone();
        if tokio::runtime::Handle::try_current().is_ok() {
            return tokio::task::block_in_place(|| runtime.block_on(self.send()));
        }
        runtime.block_on(async move {
            tokio::time::timeout(UI_WAIT, self.send())
                .await
                .unwrap_or_else(|_| Err(IdeError::unavailable(format!("{name}: the remote machine does not answer"))))
        })
    }

    /// Sends the command after the queued ones before it, without waiting for the reply.
    pub fn queue(self) -> IdeResult<()> {
        if let Some(e) = self.error {
            return Err(e);
        }
        if !self.link.connected() {
            return Err(IdeError::unavailable("The remote project is not connected."));
        }
        let link = self.link.clone();
        link.queue.send(Box::pin(self.forget())).map_err(|_| IdeError::unavailable("The remote project is closed."))
    }

    /// Sends the command past the queued ones, without waiting for the reply: for one that needs no order.
    pub fn send_at_once(self) {
        let runtime = self.link.runtime.clone();
        runtime.spawn(self.forget());
    }

    async fn forget(self) {
        let name = self.name;
        if let Err(e) = self.send::<Value>().await {
            tracing::debug!("{name}: {e}");
        }
    }
}

struct Client {
    link: Weak<RemoteLink>,
    generation: u64,
}

impl Handler for Client {
    fn on_notification(&self, method: &str, params: Value) {
        let Some(link) = self.link.upgrade() else { return };
        if link.generation.load(Ordering::Acquire) != self.generation {
            return;
        }
        match method {
            rpc::SESSION_REPLACED => (link.on_event)(LinkEvent::TakenOver),
            "event" => match serde_json::from_value::<EventMessage>(params) {
                Ok(m) => {
                    if rpc::client_accepts(&m.event, (link.authorize)().is_ok()) {
                        link.sink.emit(m.event);
                    }
                }
                Err(e) => tracing::warn!("remote event: {e}"),
            },
            "channel" => match serde_json::from_value::<ChannelMessage>(params) {
                Ok(m) => {
                    let receiver = link.channels.lock().get(&m.id).cloned();
                    if let Some(receive) = receiver {
                        receive(m.data);
                    }
                }
                Err(e) => tracing::warn!("remote channel: {e}"),
            },
            rpc::CHANNEL_END => {
                if let Some(id) = params.get("id").and_then(Value::as_u64) {
                    link.channels.lock().remove(&id);
                }
            }
            _ => {}
        }
    }

    fn on_request(&self, method: &str, _: Value) -> Result<Value, (i64, String)> {
        // A daemon asks, and waits for the answer, before it closes this connection.
        if method == rpc::SESSION_REPLACED {
            self.on_notification(method, Value::Null);
            return Ok(Value::Null);
        }
        // In particular a server cannot read this machine's plugin secrets.
        Err((ide_jsonrpc::codes::METHOD_NOT_FOUND, method.to_owned()))
    }
}

#[cfg(test)]
mod path_argument_tests {
    use super::{PathArgument, spelled_for_server};
    use std::path::PathBuf;

    #[test]
    fn a_path_made_on_windows_is_spelled_with_slashes() {
        for (made, sent) in [
            (r"/home/me/app\shop", "/home/me/app/shop"),
            (r"/home/me/app\shop\__init__.py", "/home/me/app/shop/__init__.py"),
            ("/home/me/app/shop", "/home/me/app/shop"),
            (r"C:\a\b", "C:/a/b"),
            (r"c:\a\b", "C:/a/b"),
            (r"C:/a\b", "C:/a/b"),
            (r"\\?\C:\a\b", "C:/a/b"),
            (r"\\server\share\a", "//server/share/a"),
            (r"\\?\UNC\server\share\a", "//server/share/a"),
            (r"\\wsl$\Ubuntu\home\me", "//wsl$/Ubuntu/home/me"),
            (r"app\shop", "app/shop"),
            ("", ""),
        ] {
            assert_eq!(spelled_for_server(made, true), sent, "{made}");
        }
    }

    #[test]
    fn a_path_made_elsewhere_is_sent_as_it_is() {
        // On Linux and macOS a backslash is part of a name, and a Windows server reads `C:/a/b`.
        for made in [r"/home/me/a\b.txt", "/home/me/app/shop", "C:/a/b", r"\\?\C:\a", ""] {
            assert_eq!(spelled_for_server(made, false), made);
        }
    }

    #[test]
    fn optional_and_listed_paths_are_spelled_too() {
        let joined = PathBuf::from(r"/home/me/app\shop");
        assert_eq!(joined.spelled(true).as_deref(), Some("/home/me/app/shop"));
        assert_eq!(Some(joined.clone()).spelled(true), Some(Some("/home/me/app/shop".to_owned())));
        assert_eq!(None::<PathBuf>.spelled(true), Some(None));
        assert_eq!(
            vec![joined.clone(), PathBuf::from("/tmp")].spelled(true),
            Some(vec!["/home/me/app/shop".to_owned(), "/tmp".to_owned()])
        );
        assert_eq!(joined.spelled(false).as_deref(), Some(r"/home/me/app\shop"));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_unicode_is_left_to_serde() {
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 0xff]));
        assert_eq!(path.spelled(true), None);
        assert_eq!(vec![path].spelled(true), None);
    }
}
