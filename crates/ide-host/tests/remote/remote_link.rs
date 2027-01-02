//! A remote window's host (`Host::with_remote_link`) against a real server host behind the same RPC boundary:
//! every command runs over there, nothing here.

#![cfg(unix)]

use ide_core::error::ErrorKind;
use ide_core::{EventSink, IdeError, IdeEvent, SharedSink};
use ide_host::ops::{self, Channel};
use ide_host::remote_link::{LinkEvent, RemoteLink};
use ide_host::{Host, HostConfig, rpc};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Default)]
struct Events(Mutex<Vec<IdeEvent>>);

impl EventSink for Events {
    fn emit(&self, event: IdeEvent) {
        self.0.lock().push(event);
    }
}

fn host(base: &Path, sink_for: impl Fn(&str) -> SharedSink + Send + Sync + 'static) -> Host {
    Host::new(HostConfig {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        local_data_dir: base.join("data"),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new(sink_for),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    })
}

struct Rig {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    /// The window's host, on this machine.
    here: Arc<Host>,
    link: Arc<RemoteLink>,
    /// The host of the project's machine.
    there: Arc<Host>,
    server: Arc<rpc::PeerSlot>,
    trusted: Arc<AtomicBool>,
    events: Arc<Events>,
    notices: Arc<Mutex<Vec<LinkEvent>>>,
}

impl Rig {
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::write(root.join("note.txt"), "remote text\n").unwrap();
        std::fs::create_dir_all(tmp.path().join("there/config")).unwrap();
        let server = Arc::new(rpc::PeerSlot::default());
        let slot = server.clone();
        let there =
            Arc::new(host(&tmp.path().join("there"), move |w| rpc::event_sink(slot.clone(), Some(w.to_string()))));
        let trusted = Arc::new(AtomicBool::new(true));
        let events = Arc::new(Events::default());
        let notices = Arc::new(Mutex::new(Vec::new()));
        let (allowed, seen) = (trusted.clone(), notices.clone());
        let link = RemoteLink::new(
            tokio::runtime::Handle::current(),
            Box::new(move || match allowed.load(Ordering::SeqCst) {
                true => Ok(()),
                false => Err(IdeError::invalid("not trusted")),
            }),
            events.clone(),
            move |e| seen.lock().push(e),
        );
        let here =
            Arc::new(host(&tmp.path().join("here"), |_| Arc::new(ide_core::NullSink)).with_remote_link(link.clone()));
        Self { _tmp: tmp, root, here, link, there, server, trusted, events, notices }
    }

    async fn connect(&self) {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(server);
        tokio::spawn(rpc::serve(self.there.clone(), rpc::Dispatcher::standard(), self.server.clone(), sr, sw));
        let (cr, cw) = tokio::io::split(client);
        let info = self.link.attach(|handler| Ok(ide_jsonrpc::Peer::connect(cr, cw, handler))).await.unwrap();
        assert_eq!(info.protocol, rpc::PROTOCOL_VERSION);
    }

    /// Opens the project over there, trusted.
    async fn open(&self) {
        self.connect().await;
        ops::project::open_project(&self.here, "w7", self.root.clone()).await.unwrap();
        self.there.trust.inherit(&self.root).unwrap();
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commands_run_on_the_server_and_never_here() {
    let rig = Rig::new().await;
    let note = rig.root.join("note.txt");
    let err = ops::fs::fs_read_text(&rig.here, "w7", note.clone()).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Unavailable, "without a connection nothing is read here: {err}");

    rig.open().await;
    assert!(rig.there.project("main").is_ok());
    assert!(rig.here.project("w7").is_err(), "the window's own host opened the folder");
    let doc = ops::doc::doc_open(&rig.here, "w7", note.clone()).await.unwrap();
    assert_eq!(doc.text, "remote text\n");
    let insert = ide_core::text::ChangeSet {
        changes: vec![ide_core::text::TextChange { from: 0, to: 0, insert: "ünï ".into() }],
    };
    ops::doc::doc_edit(&rig.here, "w7", doc.id, doc.version, insert).await.unwrap();
    ops::doc::doc_save(&rig.here, "w7", doc.id).await.unwrap();
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "ünï remote text\n");

    let missing = ops::doc::doc_open(&rig.here, "w7", rig.root.join("none")).await.unwrap_err();
    assert_eq!(missing.kind, ErrorKind::NotFound, "the server's own error comes back: {missing}");
    // A command that isn't async, from a thread without a runtime as the UI's.
    let (here, new) = (rig.here.clone(), rig.root.join("new.txt"));
    std::thread::spawn(move || ops::fs::fs_create_file(&here, "w7", new).unwrap()).join().unwrap();
    assert!(rig.root.join("new.txt").is_file());
}

/// A window on Windows joins the paths of a Linux project with `\`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commands_take_paths_joined_on_windows() {
    let rig = Rig::new().await;
    rig.open().await;
    rig.link.spell_as_on_windows();
    let joined = |name: &str| PathBuf::from(format!(r"{}\{name}", rig.root.display()));
    assert_eq!(ops::fs::fs_read_text(&rig.here, "w7", joined("note.txt")).await.unwrap(), "remote text\n");
    let kind = ops::fs::fs_entry_kind(&rig.here, joined("none")).await.unwrap_err().kind;
    assert_eq!(kind, ErrorKind::NotFound);
    let (here, new) = (rig.here.clone(), joined(r"sub\new.txt"));
    std::thread::spawn(move || ops::fs::fs_create_file(&here, "w7", new).unwrap()).join().unwrap();
    assert!(rig.root.join("sub/new.txt").is_file());
}

/// Cancel in the window ends what runs over there, whether it is asked through the host or as a command.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_reaches_the_request_on_the_server() {
    let rig = Rig::new().await;
    rig.open().await;
    for command in [false, true] {
        let id = ide_core::RequestId::next();
        let token = rig.there.begin_project_read_request("main", id);
        match command {
            true => ops::project::cancel_request(&rig.here, id),
            false => rig.here.cancel_request(id),
        }
        until("the cancel", || token.is_cancelled()).await;
        rig.there.end_request(id);
    }
    // One that only this machine knows is cancelled here, and nothing over there minds.
    let (id, other) = (ide_core::RequestId::next(), ide_core::RequestId::next());
    let (here, there) = (rig.here.begin_request(id), rig.there.begin_project_read_request("main", other));
    rig.here.cancel_request(id);
    assert!(here.is_cancelled());
    ops::fs::fs_read_text(&rig.here, "w7", rig.root.join("note.txt")).await.unwrap();
    assert!(!there.is_cancelled());
}

/// A command of the queue that the server takes long for holds up no cancel.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_does_not_wait_behind_the_queue() {
    let rig = Rig::new().await;
    rig.open().await;
    rig.there.set_project_trust(&rig.root, true, false).await.unwrap();
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut slow = rig.link.call("jupyter_server_add");
    slow.arg("url", &format!("http://{}", silent.local_addr().unwrap()));
    slow.arg("token", "");
    slow.queue().unwrap();
    let held = tokio::time::timeout(Duration::from_secs(10), silent.accept()).await.expect("the slow command").unwrap();
    let id = ide_core::RequestId::next();
    let token = rig.there.begin_project_read_request("main", id);
    rig.here.cancel_request(id);
    tokio::time::timeout(Duration::from_secs(2), token.cancelled()).await.expect("the cancel came late");
    drop(held);
}

/// Both machines are told. They are one process here, so the task takes the second cancel where it took the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_cancel_of_a_background_task_reaches_the_server() {
    let rig = Rig::new().await;
    rig.open().await;
    let id = ide_core::TaskId::next();
    let (cancels, handles) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(Vec::new())));
    let (first, second, kept) = (cancels.clone(), cancels.clone(), handles.clone());
    let task = ide_core::task::on_cancel(id, move || {
        *first.lock() += 1;
        kept.lock().push(ide_core::task::on_cancel(id, move || *second.lock() += 1));
    });
    ops::project::cancel_task(&rig.here, id);
    until("the second cancel", || *cancels.lock() == 2).await;
    drop(task);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_input_stays_in_order_and_output_streams_back() {
    let rig = Rig::new().await;
    rig.open().await;
    let output = Arc::new(Mutex::new(String::new()));
    let seen = output.clone();
    let options = ide_terminal::TerminalOptions {
        cwd: rig.root.clone().into(),
        shell: Some("/bin/sh".into()),
        args: Vec::new(),
        env: Default::default(),
        cols: 200,
        rows: 24,
        shell_integration: false,
    };
    let channel = Channel::new(move |chunk: String| seen.lock().push_str(&chunk));
    let id = ops::term::term_spawn(&rig.here, "w7", options, channel).await.unwrap().id;
    for c in "echo 0123456789abcdefghijklmnopqrstuvwxyz | tr a-z A-Z\n".chars() {
        ops::term::term_write(&rig.here, id, c.to_string()).unwrap();
    }
    until("the command's output", || output.lock().contains("0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ")).await;
    ops::term::term_kill(&rig.here, id).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_reach_the_window_and_a_dropped_connection_is_reported_once() {
    let rig = Rig::new().await;
    rig.open().await;
    let doc = ops::doc::doc_open(&rig.here, "w7", rig.root.join("note.txt")).await.unwrap();
    std::fs::write(rig.root.join("note.txt"), "changed over there\n").unwrap();
    ops::doc::doc_sync_from_disk(&rig.here, "w7").await.unwrap();
    until("an event of the document", || {
        rig.events.0.lock().iter().any(|e| matches!(e, IdeEvent::DocPatched { doc: d, .. } if *d == doc.id))
    })
    .await;

    ide_host::rpc::PeerHandle::current(&*rig.server).unwrap().kill();
    until("the end of the connection", || !rig.notices.lock().is_empty()).await;
    assert_eq!(*rig.notices.lock(), [LinkEvent::Closed]);
    assert!(!rig.link.connected());
    let err = ops::doc::doc_save(&rig.here, "w7", doc.id).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Unavailable);

    // The same project, document and id again.
    let instance = rig.link.instance();
    rig.connect().await;
    assert!(!instance.is_empty());
    assert_eq!(rig.link.instance(), instance, "the server went on");
    ops::project::open_project(&rig.here, "w7", rig.root.clone()).await.unwrap();
    assert_eq!(ops::doc::doc_snapshot(&rig.here, "w7", doc.id).await.unwrap().text, "changed over there\n");
    rig.link.disconnect();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*rig.notices.lock(), [LinkEvent::Closed], "a disconnect asked for is no loss");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replaced_session_says_so_whichever_way_the_server_tells() {
    let rig = Rig::new().await;
    rig.open().await;
    let peer = ide_host::rpc::PeerHandle::current(&*rig.server).unwrap();
    let answer = peer.request::<_, ()>(rpc::SESSION_REPLACED, (), None);
    tokio::time::timeout(Duration::from_secs(5), answer).await.unwrap().unwrap();
    assert_eq!(*rig.notices.lock(), [LinkEvent::TakenOver]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn withdrawn_trust_stops_every_command() {
    let rig = Rig::new().await;
    rig.open().await;
    rig.here.require_trust("w7").unwrap();
    rig.trusted.store(false, Ordering::SeqCst);
    assert!(rig.here.require_trust("w7").is_err());
    let note = rig.root.join("note.txt");
    assert_eq!(ops::fs::fs_read_text(&rig.here, "w7", note).await.unwrap_err().message, "not trusted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn global_settings_stay_here_and_project_settings_go_there() {
    use ide_workspace::SettingsScope::{Global, Project};
    let rig = Rig::new().await;
    rig.open().await;
    ops::project::settings_set(&rig.here, "w7", Global, "editor.fontSize".into(), "19".into()).unwrap();
    assert_eq!(ops::project::settings_get(&rig.here, "w7").editor.font_size, 19.0);
    assert_ne!(rig.there.global_settings.effective().editor.font_size, 19.0);
    assert!(rig.there.project("main").unwrap().settings.effective().editor.soft_wrap);
    ops::project::settings_set(&rig.here, "w7", Project, "editor.softWrap".into(), "false".into()).unwrap();
    assert!(!rig.there.project("main").unwrap().settings.effective().editor.soft_wrap);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_window_reads_the_value_the_project_has_on_its_machine() {
    let rig = Rig::new().await;
    std::fs::create_dir(rig.root.join(".openidea")).unwrap();
    let file = rig.root.join(".openidea/settings.toml");
    std::fs::write(&file, "[projectStructure]\nlinkedProjects = [\"tools\"]\n").unwrap();
    rig.open().await;
    let value = async |key: &str| ops::project::settings_value(&rig.here, "w7", key.into()).await.unwrap();
    assert!(ops::project::settings_get(&rig.here, "w7").project_structure.linked_projects.is_empty());
    assert_eq!(value("projectStructure.linkedProjects").await, r#"["tools"]"#);
    assert_eq!(value("projectStructure.none").await, "null");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_and_the_text_of_a_missing_file_are_written_on_the_server() {
    let rig = Rig::new().await;
    rig.open().await;
    let (note, copy, gone) = (rig.root.join("note.txt"), rig.root.join("new/copy.txt"), rig.root.join("gone.txt"));
    let doc = ops::doc::doc_open(&rig.here, "w7", note.clone()).await.unwrap();
    assert_eq!(*ops::doc::doc_path(&rig.here, "w7", doc.id).await.unwrap(), *note);
    let save =
        |text: &str, replace| ops::doc::doc_save_copy(&rig.here, "w7", doc.id, copy.clone(), text.to_owned(), replace);
    save("typed\n", false).await.unwrap();
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "typed\n");
    let taken = save("again\n", false).await.unwrap_err();
    assert_eq!(taken.kind, ErrorKind::AlreadyExists, "{taken}");
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "typed\n", "a file made meanwhile stays as it is");
    save("again\n", true).await.unwrap();
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "again\n");
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "remote text\n", "the document's own file stays");

    let empty = ops::doc::doc_open_missing(&rig.here, "w7", gone.clone(), None).await.unwrap();
    assert_eq!((empty.text.as_ref(), gone.exists()), ("", false));
    ops::doc::doc_save(&rig.here, "w7", empty.id).await.unwrap();
    assert!(gone.exists());
    let refused = ops::doc::doc_open_missing(&rig.here, "w7", copy, None).await.unwrap_err();
    assert_eq!(refused.kind, ErrorKind::InvalidInput, "a file that exists is opened, not replaced: {refused}");
}

/// A server that greets and then goes silent, as one behind a dead link does.
async fn silent_server(io: tokio::io::DuplexStream) {
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
    let (read, mut write) = tokio::io::split(io);
    let mut read = BufReader::new(read);
    let mut greeted = false;
    loop {
        let mut size = 0;
        loop {
            let mut line = String::new();
            if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                size = n.trim().parse().unwrap();
            }
            if line.trim().is_empty() {
                break;
            }
        }
        let mut body = vec![0; size];
        read.read_exact(&mut body).await.unwrap();
        if !std::mem::replace(&mut greeted, true) {
            let id = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["id"].clone();
            let info = serde_json::json!({
                "protocol": rpc::PROTOCOL_VERSION, "version": "", "os": "linux", "arch": "", "home": "/"
            });
            let reply = serde_json::json!({"jsonrpc": "2.0", "id": id, "result": info}).to_string();
            write.write_all(format!("Content-Length: {}\r\n\r\n{reply}", reply.len()).as_bytes()).await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_silent_host_ends_reads_the_user_waits_on_but_no_save() {
    let rig = Rig::new().await;
    let (client, server) = tokio::io::duplex(1 << 20);
    tokio::spawn(silent_server(server));
    let (cr, cw) = tokio::io::split(client);
    rig.link.attach(|handler| Ok(ide_jsonrpc::Peer::connect(cr, cw, handler))).await.unwrap();

    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let doc = ide_core::DocId(1);
    let hover = ops::lsp::lsp_hover(&rig.here, "w7", ide_core::RequestId::next(), doc, ide_core::Pos::new(0, 0))
        .await
        .unwrap_err();
    assert_eq!(hover.kind, ErrorKind::TimedOut, "{hover}");
    assert!(started.elapsed() > Duration::from_secs(40), "a language server that starts gets its time");
    let save = tokio::time::timeout(Duration::from_secs(3600), ops::doc::doc_save(&rig.here, "w7", doc)).await;
    assert!(save.is_err(), "a save is never given up on");
}
