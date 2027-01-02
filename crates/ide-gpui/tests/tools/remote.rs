//! A project opened over SSH in the IDE window: files, ports, a lost connection and a restarted server.
//! Unix only: the server a real host runs is started here.
#![cfg(unix)]

use crate::common;

use base64::Engine as _;
use common::Rig;
use gpui_kit::{
    AnyWindowHandle, App, Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::edit::editor::DocView;
use ide_gpui::infra::remote::{Port, State};
use ide_gpui::shell::workspace::{ToolId, Workspace};
use ide_gpui::vcs::git::CommitRequest;
use ide_host::{Host, HostConfig, rpc};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

const RELAY: &str = "OPENIDEA_TEST_RELAY";

/// Not a test of its own: the program the SSH server of the tests runs as `openidea-server --attach`. It joins its
/// stdin and file descriptor 3 (stdout belongs to the test harness) to the server in the test process.
#[test]
fn relay() {
    use std::os::fd::FromRawFd as _;
    let Some(socket) = std::env::var_os(RELAY) else { return };
    let mut from = std::os::unix::net::UnixStream::connect(socket).unwrap();
    let mut to = from.try_clone().unwrap();
    std::thread::spawn(move || {
        std::io::copy(&mut std::io::stdin().lock(), &mut to).ok();
        to.shutdown(std::net::Shutdown::Both).ok();
    });
    // SAFETY: the shell that started this process opened it for nothing else.
    let mut out = unsafe { std::fs::File::from_raw_fd(3) };
    let mut buffer = [0; 65536];
    while let Ok(n @ 1..) = from.read(&mut buffer) {
        out.write_all(&buffer[..n]).unwrap();
    }
    std::process::exit(0);
}

/// The other machine: an SSH server whose `openidea-server` is a host in this process, on this file system.
struct Machine {
    runtime: tokio::runtime::Runtime,
    port: u16,
    connections: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
    /// The next connection finds a server started afresh.
    restart: Arc<AtomicBool>,
    down: Arc<AtomicBool>,
    before: Before,
    /// How many calls about data sources the window made.
    database_calls: Arc<AtomicUsize>,
    /// The server's own host.
    host: Arc<Mutex<Option<Arc<Host>>>>,
}

/// Runs once, when the command of this name reaches the server.
type Before = Arc<Mutex<Option<(&'static str, Box<dyn FnOnce() + Send>)>>>;

/// Passes what the window sends on to the server, calls `before` ahead of its command and counts the calls about data
/// sources.
async fn pass_on(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    before: Before,
    database_calls: Arc<AtomicUsize>,
) {
    const DATABASE: &[u8] = b"\"db_";
    /// Longer than any command's name, which may come in two parts.
    const KEPT: usize = 64;
    let (mut buffer, mut seen, mut tail) = (vec![0; 65536], Vec::new(), Vec::new());
    while let Ok(n @ 1..) = from.read(&mut buffer).await {
        seen.drain(..seen.len().saturating_sub(KEPT));
        seen.extend_from_slice(&buffer[..n]);
        tail.extend_from_slice(&buffer[..n]);
        database_calls.fetch_add(tail.windows(DATABASE.len()).filter(|w| *w == DATABASE).count(), Ordering::SeqCst);
        tail.drain(..tail.len().saturating_sub(DATABASE.len() - 1));
        let due = before.lock().unwrap().take_if(|(name, _)| seen.windows(name.len()).any(|w| w == name.as_bytes()));
        if let Some((_, run)) = due {
            run();
        }
        if to.write_all(&buffer[..n]).await.is_err() {
            return;
        }
    }
}

type Server = (Arc<Host>, Arc<OnceLock<ide_jsonrpc::Peer>>);

fn server(base: &Path) -> Server {
    common::no_schemas(&base.join("data"));
    let slot = Arc::new(OnceLock::new());
    let sink = slot.clone();
    let host = Host::new(HostConfig {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        local_data_dir: base.join("data"),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new(move |w| {
            let sink = sink.clone();
            let window = w.to_owned();
            Arc::new(move |event| {
                let slot = CURRENT.lock().unwrap().clone().unwrap_or_else(|| sink.clone());
                rpc::event_sink(slot, Some(window.clone())).emit(event)
            })
        }),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    });
    (Arc::new(host), slot)
}

/// Where the server's events go: the connection made last, as the daemon has it.
static CURRENT: Mutex<Option<Arc<OnceLock<ide_jsonrpc::Peer>>>> = Mutex::new(None);

impl Machine {
    fn start(base: &Path) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(3).enable_all().build().unwrap();
        let (connections, restart) = (Arc::<Mutex<Vec<_>>>::default(), Arc::new(AtomicBool::new(false)));
        let (down, before) = (Arc::new(AtomicBool::new(false)), Before::default());
        let (waiting, current) = (before.clone(), Arc::<Mutex<Option<Arc<Host>>>>::default());
        let (serves, database_calls) = (current.clone(), Arc::<AtomicUsize>::default());
        let counted = database_calls.clone();
        let socket = base.join("server.sock");
        let port = runtime.block_on(async {
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let (base, held, again, off) = (base.to_owned(), connections.clone(), restart.clone(), down.clone());
            tokio::spawn(async move {
                let (mut host, _) = server(&base);
                while let Ok((stream, _)) = listener.accept().await {
                    if off.load(Ordering::SeqCst) {
                        continue;
                    }
                    if again.swap(false, Ordering::SeqCst) {
                        host = server(&base).0;
                    }
                    // As the daemon does when the window before is gone.
                    host.client_disconnected();
                    *serves.lock().unwrap() = Some(host.clone());
                    let slot = Arc::new(OnceLock::new());
                    *CURRENT.lock().unwrap() = Some(slot.clone());
                    let (r, w) = stream.into_split();
                    let (passed, r_host) = tokio::io::duplex(65536);
                    let serve = rpc::serve(host.clone(), rpc::Dispatcher::standard(), slot, r_host, w);
                    let pass = pass_on(r, passed, waiting.clone(), counted.clone());
                    let serving = tokio::spawn(async move { tokio::join!(serve, pass) });
                    held.lock().unwrap().push(serving.abort_handle());
                }
            });
            let exe = std::env::current_exe().unwrap();
            ide_ssh::testing::sshd_with_process(base_dir(&socket), move |script| {
                let mut shell = tokio::process::Command::new("sh");
                if script.contains("--attach") {
                    shell
                        .arg("-c")
                        .arg("exec 3>&1 >/dev/null; exec \"$0\" --exact remote::relay --nocapture")
                        .arg(&exe);
                    shell.env(RELAY, &socket);
                } else if script.starts_with("uname") {
                    // No release exists for it: the installed server is taken.
                    shell.arg("-c").arg("echo Test box; echo /opt/openidea-server");
                } else {
                    shell.arg("-c").arg(script);
                }
                Some(shell)
            })
            .await
        });
        Self { runtime, port, connections, restart, down, before, database_calls, host: current }
    }

    fn drop_connections(&self) {
        self.connections.lock().unwrap().drain(..).for_each(|c| c.abort());
        if let Some(peer) = CURRENT.lock().unwrap().take().and_then(|s| s.get().cloned()) {
            peer.kill();
        }
    }
}

fn base_dir(socket: &Path) -> PathBuf {
    socket.parent().unwrap().to_owned()
}

fn window_with(cx: &mut TestAppContext, what: &'static str) -> Option<VisualTestContext> {
    cx.windows().into_iter().find_map(|handle: AnyWindowHandle| {
        let mut window = VisualTestContext::from_window(handle, cx);
        window.run_until_parked();
        window.debug_bounds(what).is_some().then_some(window)
    })
}

fn wait<T>(cx: &mut TestAppContext, what: &str, mut found: impl FnMut(&mut TestAppContext) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if let Some(found) = found(cx) {
            return found;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn click(window: &mut VisualTestContext, what: &'static str) {
    window.run_until_parked();
    let at = window.debug_bounds(what).unwrap_or_else(|| panic!("{what} is not shown")).center();
    window.simulate_click(at, Modifiers::default());
    window.run_until_parked();
}

fn fill(window: &mut VisualTestContext, field: &'static str, text: &str) {
    click(window, field);
    window.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    window.simulate_input(text);
}

/// Connects with the dialog, as a user does, and returns the window of the project.
fn connect(cx: &mut TestAppContext, dir: tempfile::TempDir, host: &str, password: Option<&str>, folder: &Path) -> Rig {
    let mut dialog = connect_dialog(cx, &dir, ide_gpui::infra::remote::open);
    fill(&mut dialog, "remote-host", host);
    if let Some(password) = password {
        click(&mut dialog, "ssh-password");
        fill(&mut dialog, "remote-secret", password);
    }
    fill(&mut dialog, "remote-path", folder.to_str().unwrap());
    click(&mut dialog, "remote-connect");
    let mut dialog = wait(cx, "the host key question", |cx| window_with(cx, "accept-key"));
    click(&mut dialog, "accept-key");
    trusted(cx, dir)
}

/// The connect dialog of an app started afresh.
fn connect_dialog(cx: &mut TestAppContext, dir: &tempfile::TempDir, open: impl FnOnce(&mut App)) -> VisualTestContext {
    ide_core::process::restore_interrupts();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&dir.path().join("local"))).unwrap();
        ide_gpui::edit::vim::set_rc_home(dir.path().join("home"), cx);
        ide_gpui::ui::theme::init(cx);
        open(cx);
    });
    window_with(cx, "remote-connect").expect("the connect dialog")
}

/// Trusts the project the dialog asks about and returns its window.
fn trusted(cx: &mut TestAppContext, dir: tempfile::TempDir) -> Rig {
    let mut dialog = wait(cx, "the trust question", |cx| window_with(cx, "accept-remote"));
    click(&mut dialog, "accept-remote");
    let rig = opened(cx, dir);
    assert_eq!(rig.cx.windows().len(), 1, "the dialog closes once the project is open");
    rig
}

/// The window of the remote project, once it is open.
fn opened(cx: &mut TestAppContext, dir: tempfile::TempDir) -> Rig {
    let ws = wait(cx, "the project window", |cx| {
        let ws = cx.update(|cx| Workspace::last_opened(cx))?.upgrade()?;
        ws.read_with(cx, |w, _| w.remote().is_some() && w.project().is_some()).then_some(ws)
    });
    let handle = cx.update(|cx| Workspace::window_of(&ws.downgrade(), cx)).unwrap();
    Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) }
}

fn state(rig: &mut Rig) -> State {
    let ws = rig.ws.clone();
    ws.read_with(&rig.cx, |w, cx| w.remote().unwrap().read(cx).state().clone())
}

fn open(rig: &mut Rig, path: &Path) -> Entity<DocView> {
    let (ws, path) = (rig.ws.clone(), path.to_owned());
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    let mut found = None;
    rig.until("the file", |cx| {
        found = ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().iter().find(|t| t.read(cx).path == path).cloned());
        found.is_some()
    });
    found.unwrap()
}

fn type_at_start(rig: &mut Rig, view: &Entity<DocView>, text: &str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let text = text.to_owned();
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| s.edit_atomic(&[(0..0, text.clone())], &[(0..0, false)], window, cx))
    });
    rig.cx.run_until_parked();
}

fn save(rig: &mut Rig, view: &Entity<DocView>, file: &Path, text: &str) {
    view.update(&mut rig.cx, |v, cx| v.save(cx));
    rig.until_clocked("the save", |cx| {
        !view.read_with(cx, |v, _| v.is_dirty()) && std::fs::read_to_string(file).is_ok_and(|t| t == text)
    });
}

/// A file is edited on the other machine, a port is forwarded, and the window comes back after `drop` cut the
/// connection, with the text typed meanwhile.
///
/// `project` is the folder's name on the other machine, `here` where this one finds it.
fn walk(rig: &mut Rig, project: &Path, here: &Path, mut drop: impl FnMut(), shell: bool) {
    let ws = rig.ws.clone();
    ws.read_with(&rig.cx, |w, _| {
        let info = w.project().unwrap();
        assert_eq!(info.root, project);
        assert!(info.trusted, "the trust given to the location holds in the window");
    });
    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let tint = |rig: &mut Rig, name: &str| {
        let colors = rig.cx.update(|_, cx| ide_gpui::ui::filecolor::resolver(&backend, cx));
        colors.color_name(&project.join(name), ide_gpui::ui::filecolor::Place::ProjectView).map(str::to_owned)
    };
    assert_eq!(tint(rig, "note.txt"), None, "a file of the project is not coloured as one from elsewhere");
    let file = project.join("note.txt");
    let view = open(rig, &file);
    let file = here.join("note.txt");
    type_at_start(rig, &view, "one ");
    save(rig, &view, &file, "one text\n");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            stream.write_all(b"from over there").ok();
        }
    });
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.show_tool(ToolId::Ports, cx)));
    let session = ws.read_with(&rig.cx, |w, _| w.remote().unwrap().clone());
    let listed = session.clone();
    rig.until_clocked("the port in the list", |cx| {
        listed.read_with(cx, |s, _| s.ports().iter().any(|p| p.port.1 == port && p.listening))
    });
    let there = session.read_with(&rig.cx, |s, _| s.ports().into_iter().find(|p| p.port.1 == port).unwrap().port);
    let forward: &'static str = Box::leak(format!("port-forward-{}", there.label()).into_boxed_str());
    // Whatever else listens on this machine may put the row below the visible part of the list.
    rig.until("the row in view", |cx| {
        let (Some(rows), Some(button)) = (cx.debug_bounds("ports-rows"), cx.debug_bounds(forward)) else {
            return false;
        };
        let below = button.bottom() - rows.bottom();
        if below > px(0.) {
            cx.simulate_event(ScrollEvent {
                position: rows.center(),
                delta: ScrollDelta::Pixels(point(px(0.), -below)),
                ..Default::default()
            });
            return false;
        }
        true
    });
    click(&mut rig.cx, forward);
    let local = |rig: &Rig, port: &Port| {
        session.read_with(&rig.cx, |s, _| s.ports().into_iter().find(|p| p.port == *port).and_then(|p| p.local))
    };
    rig.until("the tunnel", |cx| {
        session.read_with(cx, |s, _| s.ports().iter().any(|p| p.port == there && p.local.is_some()))
    });
    let read = |port: u16| {
        let mut text = String::new();
        std::net::TcpStream::connect(("127.0.0.1", port)).unwrap().read_to_string(&mut text).unwrap();
        text
    };
    assert_eq!(read(local(rig, &there).unwrap()), "from over there");

    let term = ws.read_with(&rig.cx, |w, _| w.terminal().clone());
    if shell {
        rig.cx.update(|window, cx| {
            ws.update(cx, |w, cx| w.show_tool(ToolId::Terminal, cx));
            term.update(cx, |t, cx| t.new_tab(None, window, cx));
        });
        rig.until("the shell", |cx| term.read_with(cx, |t, _| t.terminal_id(0).is_some()));
    }

    drop();
    rig.until("the notice", |cx| session.read_with(cx, |s, _| matches!(s.state(), State::Waiting(_))));
    type_at_start(rig, &view, "two ");
    view.read_with(&rig.cx, |v, cx| assert_eq!(v.text(cx), "two one text\n"));
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::shell::workspace::SaveAll), cx));
    let log =
        ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect::<Vec<_>>());
    assert!(log.iter().any(|t| t.starts_with("Not saved: not connected")), "{log:?}");
    assert!(rig.cx.debug_bounds("remote-lost").is_some(), "the window says that the connection is lost");
    click(&mut rig.cx, "remote-reconnect");
    rig.until("the reconnect", |cx| session.read_with(cx, |s, _| s.is_connected()));
    assert!(rig.cx.debug_bounds("remote-lost").is_none());
    save(rig, &view, &file, "two one text\n");
    // Strip trailing spaces on save, in a project on the other machine too.
    type_at_start(rig, &view, "new\nline  \n");
    save(rig, &view, &file, "new\nline\ntwo one text\n");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let added = "new\nline\n".len();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.edit_atomic(&[(0..added, String::new())], &[(0..0, false)], window, cx);
    });
    rig.cx.run_until_parked();
    save(rig, &view, &file, "two one text\n");
    assert_eq!(read(local(rig, &there).unwrap()), "from over there", "the port is forwarded again");
    if shell {
        rig.settle(Duration::from_millis(500));
        term.read_with(&rig.cx, |t, _| assert_eq!(t.exit_code(0), None, "the shell went on"));
    }
}

fn project(dir: &Path) -> PathBuf {
    let project = dir.join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("note.txt"), "text\n").unwrap();
    project.canonicalize().unwrap()
}

/// A folder with a home of its own: the SSH client reads and writes `~/.ssh`.
fn temp() -> tempfile::TempDir {
    let dir = tempfile::Builder::new().prefix("remote-").tempdir().unwrap();
    let home = dir.path().join("local/home");
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: the tests take turns, and this comes before any thread of a test reads the environment.
    unsafe { std::env::set_var("HOME", home) };
    dir
}

/// The tests of this file change the environment, and the event route of the stand-in server is one per process.
static ALONE: Mutex<()> = Mutex::new(());

/// One test for both: the event route of the stand-in server is one per process.
#[gpui_kit::test]
fn a_project_over_ssh_is_edited_and_survives_lost_connections(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let folder = project(dir.path());
    let machine = Machine::start(dir.path());
    let host = format!("dev@127.0.0.1:{}", machine.port);
    let mut rig = connect(cx, dir, &host, Some("secret"), &folder);
    walk(&mut rig, &folder, &folder, || machine.drop_connections(), true);

    // The server went on and has unsaved text of this window.
    let file = folder.join("note.txt");
    let view = open(&mut rig, &file);
    type_at_start(&mut rig, &view, "held ");
    let (seen, ws) = (view.clone(), rig.ws.clone());
    rig.until("the edit to arrive", |cx| seen.read_with(cx, |v, _| v.is_dirty() && !v.is_unsent()));
    machine.drop_connections();
    rig.until("the notice", |cx| {
        ws.read_with(cx, |w, cx| matches!(w.remote().unwrap().read(cx).state(), State::Waiting(_)))
    });
    click(&mut rig.cx, "remote-reconnect");
    rig.until("the reconnect", |cx| ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected()));
    save(&mut rig, &view, &file, "held two one text\n");

    // The server itself was started again: it knows neither the document nor what was typed into it.
    type_at_start(&mut rig, &view, "kept ");
    rig.until("the edit to arrive", |cx| seen.read_with(cx, |v, _| v.is_dirty() && !v.is_unsent()));
    machine.restart.store(true, Ordering::SeqCst);
    machine.down.store(true, Ordering::SeqCst);
    machine.drop_connections();
    rig.until("the notice", |cx| {
        ws.read_with(cx, |w, cx| matches!(w.remote().unwrap().read(cx).state(), State::Waiting(_)))
    });
    machine.down.store(false, Ordering::SeqCst);
    rig.until_clocked("the reconnect without a click", |cx| {
        ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected())
    });
    save(&mut rig, &view, &file, "kept held two one text\n");

    // Someone else opens the project: this window stays away until asked.
    let peer = CURRENT.lock().unwrap().clone().unwrap().get().cloned().unwrap();
    machine.runtime.spawn(async move {
        peer.request::<_, serde_json::Value>(rpc::SESSION_REPLACED, serde_json::Value::Null, None).await.ok()
    });
    rig.until("the takeover", |cx| ws.read_with(cx, |w, cx| *w.remote().unwrap().read(cx).state() == State::TakenOver));
    rig.settle(Duration::from_millis(500));
    assert_eq!(state(&mut rig), State::TakenOver, "it does not take the project back by itself");
    click(&mut rig.cx, "remote-reconnect");
    rig.until("the project back", |cx| ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected()));

    // Closing asks what becomes of the server, and remembers the answer when told to.
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let close = |rig: &mut Rig| {
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.close_window(window, cx)));
        rig.cx.run_until_parked();
    };
    let choose = |rig: &mut Rig, label: &str| {
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
        rig.cx.run_until_parked();
    };
    close(&mut rig);
    overlay.read_with(&rig.cx, |o, _| {
        assert_eq!(o.title(), Some("Close Remote Development Window"));
        assert_eq!(o.labels(), ["Keep Backend Running", "Stop Backend", "Cancel"]);
    });
    choose(&mut rig, "Cancel");
    let config = rig.dir.path().join("local/config/settings.toml");
    let remembered = || std::fs::read_to_string(&config).unwrap_or_default().contains("closeRemoteWindow = \"stop\"");
    close(&mut rig);
    click(&mut rig.cx, "prompt-check");
    assert!(!remembered());
    choose(&mut rig, "Stop Backend");
    wait(cx, "the closed window", |cx| cx.windows().is_empty().then_some(()));
    assert!(remembered());
    assert!(machine.connections.lock().unwrap().last().unwrap().is_finished(), "the server let go");
    machine.runtime.shutdown_background();
}

/// A window on a trusted project with `files` on the other machine, and the project's folder there.
fn remote(cx: &mut TestAppContext, files: &[(&str, &str)]) -> (Machine, PathBuf, Rig) {
    let dir = temp();
    let folder = project(dir.path());
    for (name, text) in files {
        let file = folder.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let machine = Machine::start(dir.path());
    let host = format!("dev@127.0.0.1:{}", machine.port);
    let rig = connect(cx, dir, &host, Some("secret"), &folder);
    (machine, folder, rig)
}

/// Opens `name` with the caret before `at`.
fn open_at(rig: &mut Rig, folder: &Path, name: &str, at: &str) -> Entity<DocView> {
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let view = open(rig, &folder.join(name));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        let caret = s.text().to_string().find(at).expect("the place");
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    view
}

#[gpui_kit::test]
fn save_as_writes_the_text_on_the_other_machine(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[]);
    let view = open(&mut rig, &folder.join("note.txt"));
    type_at_start(&mut rig, &view, "one ");
    let target = folder.join("moved/copy.txt");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.write_as(target.clone(), cx)));
    let ws = rig.ws.clone();
    rig.until("the new tab", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == target))
    });
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "one text\n");
    assert_eq!(std::fs::read_to_string(folder.join("note.txt")).unwrap(), "text\n");
    machine.runtime.shutdown_background();
}

/// The prompt found the path free, and another program made the file before Save was clicked.
#[gpui_kit::test]
fn save_as_leaves_a_file_alone_that_was_made_after_the_path_was_checked(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[]);
    let view = open(&mut rig, &folder.join("note.txt"));
    type_at_start(&mut rig, &view, "one ");
    let target = folder.join("copy.txt");
    let (ws, overlay) = rig.ws.read_with(&rig.cx, |w, _| (rig.ws.clone(), w.overlay().clone()));
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.save_as(window, cx)));
    rig.cx.run_until_parked();
    // The path of the open file is selected and typed over.
    rig.cx.simulate_input(target.to_str().unwrap());
    rig.until_clocked("the path to be free", |cx| {
        overlay.read_with(cx, |o, cx| o.verdict(cx)).is_some_and(|(_, allowed)| allowed)
    });
    std::fs::write(&target, "another writer's\n").unwrap();
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Save", window, cx)));
    let said = |cx: &VisualTestContext| -> Vec<String> {
        overlay.read_with(cx, |o, _| o.log().iter().map(|e| e.text.clone()).collect())
    };
    rig.until("an answer", |cx| {
        let moved = ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == target));
        moved || said(cx).iter().any(|t| t.starts_with("Not saved"))
    });
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "another writer's\n");
    assert!(said(&rig.cx).iter().any(|t| t.contains("already exists")), "{:?}", said(&rig.cx));
    view.read_with(&rig.cx, |v, cx| assert!(v.is_dirty() && v.text(cx) == "one text\n", "the tab keeps its text"));
    machine.runtime.shutdown_background();
}

/// The connection is lost after the open file changed and before the server could say that the refactoring is done.
#[gpui_kit::test]
fn undo_works_after_the_connection_was_lost_during_a_refactoring(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[]);
    let view = open_at(&mut rig, &folder, "note.txt", "text");
    let (ws, backend) = rig.ws.read_with(&rig.cx, |w, _| (rig.ws.clone(), w.backend().clone()));
    let server = machine.host.lock().unwrap().clone().unwrap();
    let (release, held) = std::sync::mpsc::channel();
    server.projects()[0].documents.test_hold_report_until(held);
    let range = ide_core::Range::new(ide_core::Pos::new(0, 0), ide_core::Pos::new(0, 4));
    let edits = vec![ide_core::TextEdit { range, new_text: "word".into() }];
    let file = ide_core::FileEdit::Edit { path: folder.join("note.txt").into(), edits, version: None };
    let edit = ide_core::WorkspaceEdit { files: vec![file], preconditions: Vec::new() };
    let task = rig.cx.update(|_, cx| {
        backend.call(cx, move |host, w| async move { ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await })
    });
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(task.await)).detach());
    let text = |cx: &VisualTestContext| view.read_with(cx, |v, cx| v.text(cx));
    rig.until("the change", |cx| text(cx) == "word\n");

    machine.drop_connections();
    rig.until("the notice", |cx| {
        ws.read_with(cx, |w, cx| matches!(w.remote().unwrap().read(cx).state(), State::Waiting(_)))
    });
    release.send(()).unwrap();
    rig.settle(Duration::from_millis(300));
    click(&mut rig.cx, "remote-reconnect");
    rig.until("the reconnect", |cx| ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected()));
    rig.settle(Duration::from_millis(500));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the undo", |cx| text(cx) == "text\n");
    machine.runtime.shutdown_background();
}

/// The new server numbers its moves from 1 again: a tab must not take its first one for the one it remembers.
#[gpui_kit::test]
fn undo_after_the_server_was_started_again_leaves_the_moves_of_the_new_one_alone(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let files = [("money.py", "x = 1\n"), ("main.py", "import money\n")];
    let (machine, folder, mut rig) = remote(cx, &files);
    let main = open_at(&mut rig, &folder, "main.py", "import");
    let (ws, tree, overlay) = rig.ws.read_with(&rig.cx, |w, _| (rig.ws.clone(), w.tree().clone(), w.overlay().clone()));
    let rename = |rig: &mut Rig, from: &str, to: &str| {
        let (from, target) = (folder.join(from), folder.join(to));
        rig.cx.update(|window, cx| {
            tree.update(cx, |t, cx| {
                t.select(from, cx);
                t.rename_selected(window, cx)
            })
        });
        let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned().unwrap());
        rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value(to.to_owned(), window, cx)));
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Rename", window, cx)));
        rig.until("the rename", |_| target.is_file());
        rig.settle(Duration::from_millis(500));
    };
    rename(&mut rig, "money.py", "price.py");
    let text = |cx: &VisualTestContext| main.read_with(cx, |v, cx| v.text(cx));
    rig.until("the import", |cx| text(cx) == "import price as money\n" && main.read_with(cx, |v, _| v.refactoring()));

    machine.restart.store(true, Ordering::SeqCst);
    machine.drop_connections();
    rig.until("the notice", |cx| {
        ws.read_with(cx, |w, cx| matches!(w.remote().unwrap().read(cx).state(), State::Waiting(_)))
    });
    click(&mut rig.cx, "remote-reconnect");
    rig.until("the reconnect", |cx| ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected()));
    rig.settle(Duration::from_millis(500));
    rename(&mut rig, "note.txt", "new.txt");

    let state = main.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.settle(Duration::from_millis(500));
    assert!(folder.join("new.txt").is_file() && folder.join("price.py").is_file(), "no file is renamed back");
    machine.runtime.shutdown_background();
}

/// The manifest lookups join the folder of the other machine with a name; on Windows that puts a `\` between them.
/// The accounts of this machine serve a project on the other one: the calls are made here, and the other machine
/// gets no token.
#[gpui_kit::test]
fn forge_accounts_of_this_machine_serve_a_project_of_the_other(cx: &mut TestAppContext) {
    use ide_gitlab::mock::{MockServer, fixture};
    ide_ssh::secrets::testing::use_memory_store();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let (github, gitlab) = rt.block_on(async { (MockServer::start().await, MockServer::with_fixtures().await) });
    let code = serde_json::json!({"device_code": "dev", "user_code": "WDJB-MJHT", "expires_in": 900, "interval": 0});
    github.on("POST", "/login/device/code", 200, &code.to_string());
    github.on("POST", "/login/oauth/access_token", 200, r#"{"access_token":"gho_here"}"#);
    github.on("GET", "/api/v3/user", 200, r#"{"login":"alice"}"#);
    let repo = serde_json::json!({"data": {"viewer": {"login": "alice"}, "repository": {
        "nameWithOwner": "me/app", "url": format!("{}/me/app", github.url)}}});
    github.on("POST", "/api/graphql", 200, &repo.to_string());

    let (machine, here, mut rig) = remote(cx, &[]);
    let git = |args: &[&str]| common::git_cli(&here, args);
    git(&["init", "-q", "-b", "main"]);
    git(&["remote", "add", "origin", &format!("{}/me/app.git", github.url)]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (host, window) = (backend.host.clone(), backend.window.clone());
    let accounts = host.github.clone();
    let pending = accounts.begin(&github.url, "client-1").unwrap();
    accounts.finish(&pending, &ide_core::CancellationToken::new()).unwrap();
    let ask = |rig: &mut Rig| {
        let (send, answer) = std::sync::mpsc::channel();
        rig.cx.update(|_, cx| {
            backend
                .call(cx, move |host, w| async move {
                    send.send(ide_host::ops::github::gh_availability(&host, &w, None).await).ok();
                    Ok(())
                })
                .detach()
        });
        let mut found = None;
        rig.until("the answer", |_| {
            found = found.take().or_else(|| answer.try_recv().ok());
            found.is_some()
        });
        found.unwrap()
    };
    let end = Instant::now() + Duration::from_secs(30);
    let found = loop {
        // The other machine notices the new repository a moment later.
        match ask(&mut rig) {
            Ok(ide_github::GhAvailability::Ready { repo, login }) => break (repo.name_with_owner, login),
            other => assert!(Instant::now() < end, "{other:?}"),
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(found, ("me/app".to_owned(), Some("alice".to_owned())));
    let other = machine.host.lock().unwrap().clone().unwrap();
    assert!(other.github.accounts().is_empty());

    // GitLab: the same, and what needs the files over there says so.
    rt.block_on(host.gitlab.add_token(&gitlab.url, "glpat-1", "")).unwrap();
    git(&["remote", "set-url", "origin", &format!("{}/gitlab-org/gitlab-runner.git", gitlab.url)]);
    let project = rt.block_on(ide_host::gitlab::with_project(&host, &window, |client, link| async move {
        client.get::<serde_json::Value>(&format!("projects/{}", link.project.replace('/', "%2F")), &[]).await
    }));
    assert_eq!(project.unwrap(), serde_json::from_str::<serde_json::Value>(fixture::PROJECT).unwrap());
    let cancel = ide_core::CancellationToken::new();
    let checkout = rt.block_on(ide_host::gitlab::fetch_merge_request(&host, &window, 1, "fix", false, cancel));
    assert!(checkout.unwrap_err().message.contains("another machine"));
}

#[gpui_kit::test]
fn a_path_joined_on_windows_is_found_on_the_other_machine(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, rig) = remote(cx, &[("app/Cargo.toml", "[package]\n")]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let joined = |rest: &str| PathBuf::from(format!("{}{rest}", folder.display()));
    let manifest = joined(r"\app\Cargo.toml");
    assert!(!backend.exists(&manifest), "on Linux and macOS a backslash is part of a name");
    backend.host.remote_link().unwrap().spell_as_on_windows();
    assert!(backend.is_file(&manifest) && backend.is_dir(&joined(r"\app")));
    assert!(!backend.exists(&joined(r"\app\none")));
    assert_eq!(ide_gpui::backend::read_text(&backend.host, &manifest).unwrap(), "[package]\n");
    machine.runtime.shutdown_background();
}

/// The two machines of these tests share a disk, so the file is out of sight until the server is asked to move it: the
/// window must not look for it on its own computer.
#[gpui_kit::test]
fn a_file_of_the_other_machine_is_renamed_and_moved_in_the_tree(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[("sub/keep.txt", "")]);
    let (tree, overlay) = rig.ws.read_with(&rig.cx, |w, _| (w.tree().clone(), w.overlay().clone()));
    let away = folder.parent().unwrap().join("away.txt");
    for (rename, from, answer, to) in
        [(true, "note.txt", "new.txt", "new.txt"), (false, "new.txt", "sub", "sub/new.txt")]
    {
        let (from, to) = (folder.join(from), folder.join(to));
        rig.cx.update(|window, cx| {
            tree.update(cx, |t, cx| {
                t.select(from.clone(), cx);
                if rename { t.rename_selected(window, cx) } else { t.run_command(16, window, cx) }
            });
        });
        let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned().unwrap());
        rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value(answer.to_owned(), window, cx)));
        std::fs::rename(&from, &away).unwrap();
        let (hidden, back) = (away.clone(), from.clone());
        let put_back = Box::new(move || std::fs::rename(hidden, back).unwrap());
        *machine.before.lock().unwrap() = Some(("refactor_move_files", put_back));
        let button = if rename { "Rename" } else { "Refactor" };
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(button, window, cx)));
        rig.until("the file in its new place", |_| to.is_file() && !from.exists());
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "text\n");
    }
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn find_usages_lists_those_on_the_other_machine(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let pom = "<project xmlns=\"http://maven.apache.org/POM/4.0.0\">\n  <modelVersion>4.0.0</modelVersion>\n  \
               <groupId>g</groupId><artifactId>a</artifactId><version>1</version>\n  <properties>\n    \
               <lib.version>3.14</lib.version>\n  </properties>\n  <description>${lib.version}</description>\n</project>\n";
    let (machine, folder, mut rig) = remote(cx, &[("pom.xml", pom)]);
    open_at(&mut rig, &folder, "pom.xml", "lib.version}");
    rig.cx.dispatch_action(ide_gpui::code::lsp::FindReferences);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    rig.until("the usages", |cx| {
        panel.read_with(cx, |p, _| p.groups().iter().any(|g| g.path == folder.join("pom.xml")))
    });
    let lines: Vec<u32> = panel.read_with(&rig.cx, |p, _| p.groups()[0].hits.iter().map(|h| h.line).collect());
    assert_eq!(lines, [4, 6]);
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn a_file_type_is_added_to_those_the_other_machine_has(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let kept = "[files.fileTypeOverrides]\n\"kept.txt\" = \"json\"\n";
    let (machine, folder, mut rig) = remote(cx, &[(".openidea/settings.toml", kept)]);
    let view = open_at(&mut rig, &folder, "note.txt", "text");
    rig.cx.dispatch_action(ide_gpui::project::filetypes::OverrideFileType);
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.until("the list of types", |cx| chooser.read_with(cx, |c, _| c.is_open()));
    rig.cx.update(|window, cx| {
        chooser.update(cx, |c, cx| {
            c.set_query("Markdown", window, cx);
            c.pick(window, cx)
        })
    });
    rig.until("Markdown", |cx| view.read_with(cx, |v, _| v.language == "markdown"));
    let settings = std::fs::read_to_string(folder.join(".openidea/settings.toml")).unwrap();
    assert!(settings.contains("note.txt") && settings.contains("kept.txt"), "{settings}");
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn context_actions_change_a_file_of_the_other_machine(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[("a.json", "{\n  \"b\": 1,\n  \"a\": 2\n}\n")]);
    let view = open_at(&mut rig, &folder, "a.json", "\"a\"");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let listed = |cx: &VisualTestContext| {
        let title = "Sort properties alphabetically";
        state.read_with(cx, |s, _| s.code_action_menu_state().items.iter().position(|i| i.action.title == title))
    };
    rig.cx.simulate_keystrokes("alt-enter");
    rig.until_clocked("the action", |cx| listed(cx).is_some());
    for _ in 0..listed(&rig.cx).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), "{\n  \"a\": 2,\n  \"b\": 1\n}\n");
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn inspections_report_on_a_file_of_the_other_machine(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[("a.html", "<img src=\"a.png\">\n")]);
    let file = folder.join("a.html");
    open(&mut rig, &file);
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    rig.until_clocked("the problem", |cx| {
        intel.read_with(cx, |i, _| i.diagnostics_for(&file).iter().any(|d| d.message.contains("alt")))
    });
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn the_open_file_of_the_other_machine_goes_along_with_a_message(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[]);
    open_at(&mut rig, &folder, "note.txt", "text");
    let agent = rig.ws.read_with(&rig.cx, |w, _| w.agent_panel());
    let context = agent.update(&mut rig.cx, |a, cx| {
        a.display.attach_open_file = true;
        a.open_file_context(cx)
    });
    assert_eq!(context.map(|c| c.path.to_path_buf()), Some(folder.join("note.txt")));
    machine.runtime.shutdown_background();
}

/// The two machines of these tests share a disk, so the picture becomes the other machine's only when the server is
/// asked for it.
#[gpui_kit::test]
fn a_picture_of_the_project_is_attached_as_the_other_machine_has_it(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[("logo.png", "here")]);
    let picture = folder.join("logo.png");
    let there = picture.clone();
    let put = Box::new(move || std::fs::write(there, "there").unwrap());
    *machine.before.lock().unwrap() = Some(("fs_read_image", put));
    let agent = rig.ws.read_with(&rig.cx, |w, _| w.agent_panel());
    agent.update(&mut rig.cx, |a, cx| a.attach_paths(vec![picture], cx));
    let panel = agent.clone();
    rig.until("the picture", |cx| panel.read_with(cx, |a, _| !a.images.is_empty() || a.error.is_some()));
    agent.read_with(&rig.cx, |a, _| {
        assert_eq!(a.error, None);
        assert_eq!(a.images[0].name.as_deref(), Some("logo.png"));
        assert_eq!(a.images[0].data, base64::engine::general_purpose::STANDARD.encode("there"));
    });
    machine.runtime.shutdown_background();
}

/// A path dropped from another application names a file of this computer, whatever the other machine has there.
#[gpui_kit::test]
fn files_of_this_computer_are_not_taken_for_those_of_the_other_machine(cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent};
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[]);
    let (text, picture) = (rig.dir.path().join("mine.txt"), rig.dir.path().join("mine.png"));
    std::fs::write(&text, "mine").unwrap();
    std::fs::write(&picture, "mine").unwrap();
    let (ws, overlay) = rig.ws.read_with(&rig.cx, |w, _| (rig.ws.clone(), w.overlay().clone()));
    let refused = |cx: &VisualTestContext| {
        overlay.read_with(cx, |o, _| o.log().iter().filter(|e| e.text.contains("files of this computer")).count())
    };
    for (place, times) in [("empty-editor", 1), ("tree-root", 2)] {
        rig.until("the place for the drop", |cx| cx.debug_bounds(place).is_some());
        let position = rig.cx.debug_bounds(place).unwrap().center();
        rig.cx.simulate_event(FileDropEvent::Entered { position, paths: ExternalPaths(vec![text.clone()].into()) });
        rig.cx.simulate_event(FileDropEvent::Submit { position });
        rig.settle(Duration::from_millis(300));
        assert_eq!(refused(&rig.cx), times, "{place}");
    }
    assert!(!folder.join("mine.txt").exists());
    assert_eq!(ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len()), 0);

    // The agent gets the picture itself, and no reference to a file it cannot read.
    let agent = ws.read_with(&rig.cx, |w, _| w.agent_panel());
    agent.update(&mut rig.cx, |a, cx| a.attach_files_here(vec![text, picture], cx));
    agent.read_with(&rig.cx, |a, _| {
        assert!(a.files.is_empty() && a.error.as_ref().is_some_and(|e| e.contains("files of this computer")));
        assert_eq!(a.images.iter().map(|i| i.name.as_deref()).collect::<Vec<_>>(), [Some("mine.png")]);
    });
    machine.runtime.shutdown_background();
}

/// The same folder on two machines: what an agent may do on one says nothing about the other.
#[gpui_kit::test]
fn the_settings_of_new_tasks_stay_with_the_machine_of_the_project(cx: &mut TestAppContext) {
    use ide_agent::Isolation;
    use ide_gpui::ai::agent::AgentPanel;
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[]);
    let (first, overlay) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.overlay().clone()));
    let known = rig.ws.read_with(&rig.cx, |w, _| w.agent_panel());
    let mut agent = None;
    rig.until("the agents", |cx| {
        agent = known.read_with(cx, |p, _| p.providers.iter().find(|a| a.id == "codex").cloned());
        agent.is_some()
    });
    let agent = ide_agent::AgentProvider { installed: true, ..agent.unwrap() };
    // The panel of a window on the folder of `backend`'s machine, which offers one agent.
    let panel = |rig: &mut Rig, backend: Backend| {
        let (overlay, agent) = (overlay.clone(), agent.clone());
        rig.cx.update(|window, cx| {
            let panel = gpui_kit::AppContext::new(cx, |cx| AgentPanel::new(backend, overlay, window, cx));
            panel.update(cx, |p, cx| p.providers_answered(p.providers_asked, vec![agent], cx));
            panel
        })
    };
    let settings = |rig: &Rig, panel: &Entity<AgentPanel>| {
        panel.read_with(&rig.cx, |p, _| (p.provider.clone(), p.new_config.get("mode").cloned(), p.isolation))
    };
    let location = "ssh://dev@other.test/project";
    let other = rig.cx.update(|_, cx| Backend::for_remote_window(location, cx)).unwrap().0;
    other.host.remote_link().unwrap().set_root(folder.clone());

    let allowed = panel(&mut rig, first.clone());
    allowed.update(&mut rig.cx, |p, cx| {
        p.provider = Some("codex".into());
        p.isolation = Isolation::Worktree;
        p.choose_config("mode", "bypassPermissions".into(), cx);
    });
    let next = panel(&mut rig, other.clone());
    assert_eq!(settings(&rig, &next), (Some("codex".into()), None, Isolation::Local), "only the agent goes along");

    next.update(&mut rig.cx, |p, cx| p.choose_config("mode", "plan".into(), cx));
    let again = panel(&mut rig, first);
    let chosen = (Some("codex".into()), Some("bypassPermissions".into()), Isolation::Worktree);
    assert_eq!(settings(&rig, &again), chosen, "each machine keeps its own");
    let again = panel(&mut rig, other);
    assert_eq!(settings(&rig, &again), (Some("codex".into()), Some("plan".into()), Isolation::Local));
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn data_sources_of_the_other_machine_are_offered(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let sources = "<project><component name=\"DataSourceManagerImpl\"><data-source name=\"Shop\" uuid=\"u-1\">\
                   <driver-ref>postgresql</driver-ref><jdbc-url>jdbc:postgresql://db.test:5432/shop</jdbc-url>\
                   </data-source></component></project>";
    let (machine, _, mut rig) = remote(cx, &[(".idea/dataSources.xml", sources)]);
    let ws = rig.ws.clone();
    let database = ws.read_with(&rig.cx, |w, _| w.database_panel());
    database.update(&mut rig.cx, |d, cx| d.offer_idea_sources(cx));
    rig.until("the data sources", |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text.contains("Shop")))
    });
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn completion_outside_sql_asks_the_other_machine_nothing_about_databases(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let go = "package a\n\nfunc f() {\n\tobj.Name()\n\tdb.Query(\"SELECT id FROM \")\n}\n";
    let (machine, folder, mut rig) = remote(cx, &[("a.go", go)]);
    let view = open_at(&mut rig, &folder, "a.go", "Name()");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let provider = state.read_with(&rig.cx, |s, _| s.lsp().completion_provider.clone()).expect("a provider");
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    // Opening the file checks the names in its SQL.
    rig.until_clocked("the check", |_| machine.database_calls.load(Ordering::SeqCst) > 0);
    rig.cx.run_until_parked();
    let calls = |rig: &mut Rig, place: &str| {
        // What the check found out about the connections is not known for ever.
        ide_gpui::database::sqlstrings::forget(&backend.host, &backend.window, "");
        let before = machine.database_calls.load(Ordering::SeqCst);
        let (text, at) = (state.read_with(&rig.cx, |s, _| s.text().clone()), go.find(place).unwrap() + place.len());
        let trigger_kind = lsp_types::CompletionTriggerKind::INVOKED;
        let context = lsp_types::CompletionContext { trigger_kind, trigger_character: None };
        let task = rig.cx.update(|window, cx| provider.completions(&text, at, context, window, cx));
        let done = Arc::new(AtomicBool::new(false));
        let ended = done.clone();
        rig.cx.update(|_, cx| {
            cx.spawn(async move |_| {
                task.await.ok();
                ended.store(true, Ordering::SeqCst);
            })
            .detach()
        });
        rig.until("the completions", |_| done.load(Ordering::SeqCst));
        machine.database_calls.load(Ordering::SeqCst) - before
    };
    assert_eq!(calls(&mut rig, "obj."), 0);
    assert_ne!(calls(&mut rig, "FROM "), 0, "in SQL the connections count");
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn an_unlinked_maven_project_joins_those_the_other_machine_has(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let pom = "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>a</artifactId>\
               <version>1</version></project>";
    let kept = "[languages.java.maven]\nunlinkedProjects = [\"kept/pom.xml\"]\n";
    let (machine, folder, mut rig) = remote(cx, &[("pom.xml", pom), (".openidea/settings.toml", kept)]);
    let maven = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    maven.update(&mut rig.cx, |m, cx| m.set_linked(&folder.join("pom.xml"), false, cx));
    let settings = folder.join(".openidea/settings.toml");
    rig.until("the setting", |_| std::fs::read_to_string(&settings).unwrap().contains("\"pom.xml\""));
    let text = std::fs::read_to_string(&settings).unwrap();
    assert!(text.contains("kept/pom.xml"), "{text}");
    machine.runtime.shutdown_background();
}

/// Each is shown and changed from the list the project's machine has: nothing of it is lost.
#[gpui_kit::test]
fn lists_of_the_project_are_shown_and_changed_as_the_other_machine_has_them(cx: &mut TestAppContext) {
    use ide_gpui::infra::deploy::{ConfigDialog, ConfigEvent};
    use ide_gpui::lang::rust::packages::cargofeatures;
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let kept = "[[deployment.groups]]\nid = \"kept-group\"\nname = \"Kept\"\n\
                [[deployment.servers]]\nid = \"kept-server\"\nname = \"Kept\"\nkind = \"local\"\nrootPath = \"/srv\"\n\
                [[scopes]]\nname = \"note.txt\"\npattern = \"file:note.txt\"\n\
                [[fileColors.colors]]\nscope = \"note.txt\"\ncolor = \"green\"\n\
                [languages.rust]\nfeatures = [\"app/kept\"]\n";
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[features]\nkept = []\nadded = []\n";
    let (machine, folder, mut rig) = remote(cx, &[(".openidea/settings.toml", kept), ("Cargo.toml", manifest)]);
    let stored = || std::fs::read_to_string(folder.join(".openidea/settings.toml")).unwrap();
    let ws = rig.ws.clone();

    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.deployment_configuration(window, cx)));
    let dialog = ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<ConfigDialog>()).unwrap();
    rig.until("the servers", |cx| dialog.read_with(cx, |d, _| d.servers.len() == 1 && d.groups.len() == 1));
    dialog.update(&mut rig.cx, |_, cx| cx.emit(ConfigEvent::AddGroup("Added".into())));
    rig.until("the group", |cx| dialog.read_with(cx, |d, _| d.groups.len() == 2));
    assert!(stored().contains("kept-group") && stored().contains("group-added"), "{}", stored());
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.close_dialog(window, cx)));

    let view = open_at(&mut rig, &folder, "Cargo.toml", "added");
    let feature = |cx: &mut VisualTestContext, row| view.read_with(cx, |v, _| v.decor.marks.feature_at(row));
    rig.until("the chosen feature", |cx| feature(cx, 5) == Some(("app/kept".into(), true)));
    view.update(&mut rig.cx, |v, cx| cargofeatures::toggle(v, "app/added".into(), cx));
    rig.until("the other feature", |cx| feature(cx, 6) == Some(("app/added".into(), true)));
    assert!(stored().contains("app/kept") && stored().contains("app/added"), "{}", stored());

    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let color = |cx: &mut VisualTestContext, name: &str| {
        let colors = cx.update(|_, cx| ide_gpui::ui::filecolor::resolver(&backend, cx));
        colors.color_name(&folder.join(name), ide_gpui::ui::filecolor::Place::EditorTabs).map(str::to_owned)
    };
    rig.until("the colour", |cx| color(cx, "note.txt").as_deref() == Some("green"));
    let editors = ws.read_with(&rig.cx, |w, _| w.editors().clone());
    editors.update(&mut rig.cx, |a, cx| a.set_file_color(&folder.join("Cargo.toml"), Some("blue"), cx));
    rig.until("the new colour", |cx| color(cx, "Cargo.toml").as_deref() == Some("blue"));
    assert_eq!(color(&mut rig.cx, "note.txt").as_deref(), Some("green"));
    assert_eq!(stored().matches("note.txt").count(), 3, "{}", stored());
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn a_switch_of_the_project_is_shown_as_the_other_machine_has_it(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let on = "[languages.typescript]\nwatchProblems = true\n";
    let (machine, folder, mut rig) = remote(cx, &[(".openidea/settings.toml", on)]);
    let problems = rig.ws.read_with(&rig.cx, |w, _| w.problems());
    rig.until("the switch", |cx| problems.read_with(cx, |p, _| p.tsc_watch()));
    problems.update(&mut rig.cx, |p, cx| p.set_tsc_watch(false, cx));
    rig.until("the switch to go off", |cx| problems.read_with(cx, |p, _| !p.tsc_watch()));
    let text = std::fs::read_to_string(folder.join(".openidea/settings.toml")).unwrap();
    assert!(!text.contains("watchProblems = true"), "{text}");
    machine.runtime.shutdown_background();
}

/// What is kept of the unsaved text of `path`, once it is on this machine's disk.
fn recovered(rig: &mut Rig, path: &Path) -> ide_gpui::app::recovery::Entry {
    let folder = rig.dir.path().join("local/data/recovery");
    let mut kept = None;
    rig.until_clocked("the recovery file", |_| {
        let files = std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|f| f.path());
        kept = files
            .filter(|f| f.extension().is_some_and(|e| e == "json"))
            .filter_map(|f| serde_json::from_slice(&std::fs::read(f).ok()?).ok())
            .find(|entry: &ide_gpui::app::recovery::Entry| entry.path == path);
        kept.is_some()
    });
    kept.unwrap()
}

/// The two machines of these tests share a disk: what the file is changed to after it was opened stands for the one
/// this machine has at the same path.
#[gpui_kit::test]
fn recovered_text_keeps_the_permissions_the_file_has_on_the_other_machine(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[("run.sh", "echo\n")]);
    let script = folder.join("run.sh");
    let chmod = |mode| std::fs::set_permissions(&script, std::fs::Permissions::from_mode(mode)).unwrap();
    chmod(0o755);
    let view = open(&mut rig, &script);
    chmod(0o640);
    type_at_start(&mut rig, &view, "one ");
    let kept = recovered(&mut rig, &script);
    assert_eq!(kept.mode, Some(0o755));
    machine.runtime.shutdown_background();
}

/// The settings of a project with the deployment servers `one` and `two`, which are folders beside it.
fn two_servers(default: &str) -> String {
    let server = |id: &str| {
        format!(
            "[[deployment.servers]]\nid = \"{id}\"\nname = \"{id}\"\nkind = \"local\"\nrootPath = \"{{base}}/{id}\"\n\
             mappings = [{{ local = \"\", deployment = \"/\", web = \"\" }}]\n"
        )
    };
    format!("[deployment]\ndefaultServer = \"{default}\"\n{}{}", server("one"), server("two"))
}

/// A project whose server was told of `one` as the default, which the window shows; and what changes that over there,
/// with a word to nobody.
fn deploying(cx: &mut TestAppContext) -> (Machine, PathBuf, Rig, impl Fn(&str) + use<>) {
    let (machine, folder, mut rig) = remote(cx, &[]);
    let base = folder.parent().unwrap().to_owned();
    for server in ["one", "two"] {
        std::fs::create_dir(base.join(server)).unwrap();
    }
    let settings = folder.join(".openidea/settings.toml");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let choose = move |default: &str| {
        std::fs::write(&settings, two_servers(default).replace("{base}", base.to_str().unwrap())).unwrap();
    };
    choose("one");
    reload(&machine);
    rig.ws.read_with(&rig.cx, |w, _| w.backend().refresh_project_values("deployment"));
    until_default(&mut rig, "one");
    (machine, folder, rig, choose)
}

/// The server takes over what its settings files hold.
fn reload(machine: &Machine) {
    let host = machine.host.lock().unwrap().clone().unwrap();
    host.project("main").unwrap().settings.reload();
}

fn until_default(rig: &mut Rig, server: &str) {
    let ws = rig.ws.clone();
    let shown = |cx: &VisualTestContext| ws.read_with(cx, |w, _| w.deployment_settings().default_server);
    let end = Instant::now() + Duration::from_secs(10);
    while shown(&rig.cx) != server && Instant::now() < end {
        rig.settle(Duration::from_millis(50));
    }
    assert_eq!(shown(&rig.cx), server);
}

/// A server that was started again has read a file changed meanwhile, and raises no event for it.
#[gpui_kit::test]
fn the_settings_of_the_other_machine_are_asked_for_again_after_a_reconnect(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, _, mut rig, choose) = deploying(cx);
    let ws = rig.ws.clone();
    choose("two");
    machine.restart.store(true, Ordering::SeqCst);
    machine.drop_connections();
    rig.until("the notice", |cx| {
        ws.read_with(cx, |w, cx| matches!(w.remote().unwrap().read(cx).state(), State::Waiting(_)))
    });
    click(&mut rig.cx, "remote-reconnect");
    rig.until("the reconnect", |cx| ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected()));
    until_default(&mut rig, "two");
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn an_upload_goes_to_the_default_server_the_other_machine_has_now(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig, choose) = deploying(cx);
    open(&mut rig, &folder.join("note.txt"));
    choose("two");
    reload(&machine);
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.upload_to_default_server(window, cx)));
    let uploaded = |server: &str| folder.parent().unwrap().join(server).join("note.txt").is_file();
    rig.until("the upload", |_| uploaded("one") || uploaded("two"));
    assert_eq!((uploaded("one"), uploaded("two")), (false, true));
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn a_cancelled_commit_and_push_stops_on_the_other_machine(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let (bare, started) = (dir.path().join("origin.git"), dir.path().join("started"));
    let folder = project(dir.path());
    common::git_cli(dir.path(), &["init", "-q", "--bare", bare.to_str().unwrap()]);
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.name", "Tester"],
        &["config", "user.email", "t@example.com"],
        &["config", "commit.gpgsign", "false"],
        &["add", "-A"],
        &["commit", "-q", "-m", "first"],
        &["remote", "add", "origin", bare.to_str().unwrap()],
        &["push", "-q", "-u", "origin", "main"],
    ] {
        common::git_cli(&folder, args);
    }
    // The hook would let the commit through: what stops it is the cancel.
    let hook = folder.join(".git/hooks/pre-commit");
    std::fs::write(&hook, format!("#!/bin/sh\necho > '{}'\nsleep 3\n", started.display())).unwrap();
    common::make_executable(&hook);
    std::fs::write(folder.join("note.txt"), "changed\n").unwrap();
    let machine = Machine::start(dir.path());
    let host = format!("dev@127.0.0.1:{}", machine.port);
    let mut rig = connect(cx, dir, &host, Some("secret"), &folder);

    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    rig.until("the change", |cx| git.read_with(cx, |g, _| !g.changes.is_empty()));
    let request = CommitRequest {
        message: "second".into(),
        include: Some(vec![folder.join("note.txt")]),
        push: true,
        ..Default::default()
    };
    git.update(&mut rig.cx, |g, cx| g.commit_with(request, cx));
    rig.until("the hook to start", |_| started.exists());
    git.update(&mut rig.cx, |g, cx| g.cancel_commit(cx));
    // Longer than the hook takes: a commit that goes on would be made, and pushed, by then.
    rig.settle(Duration::from_secs(5));
    assert_eq!(common::git_cli(&folder, &["log", "--format=%s"]).trim(), "first", "nothing is committed");
    assert_eq!(common::git_cli(&bare, &["log", "--format=%s", "main"]).trim(), "first", "nor pushed");
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
#[ignore = "needs python3"]
fn the_python_console_runs_on_the_other_machine(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, mut rig) = remote(cx, &[("pyproject.toml", "[project]\nname = \"repl\"\nversion = \"0\"\n")]);
    let made =
        std::process::Command::new("python3").args(["-m", "venv", "--without-pip"]).arg(folder.join(".venv")).status();
    assert!(made.unwrap().success());
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.cx.dispatch_action(ide_gpui::lang::py::pyconsole::ShowPythonConsole);
    rig.cx.update(|window, _| window.refresh());
    let console = rig.ws.read_with(&rig.cx, |w, _| w.python_console());
    rig.until("the driver", |cx| {
        console.read_with(cx, |c, _| c.status == ide_gpui::lang::py::pyconsole::Status::Idle && c.header.is_some())
    });
    machine.runtime.shutdown_background();
}

/// Saves the pattern `$e$.unwrap()` as the inspection `name` in a window on a project with the settings `settings`; what
/// the panel says then.
fn save_inspection(cx: &mut TestAppContext, settings: &str, name: &'static str) -> (Machine, PathBuf, Rig, String) {
    let files = [("a.rs", "fn f() { g().unwrap(); }\n"), (".openidea/settings.toml", settings)];
    let (machine, folder, mut rig) = remote(cx, &files);
    open_at(&mut rig, &folder, "a.rs", "g()");
    rig.cx.dispatch_action(ide_gpui::code::analysis::structural::ReplaceStructurally);
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, cx| w.inspection().read(cx).analysis.clone().expect("the panel"));
    panel.update_in(&mut rig.cx, |p, window, cx| {
        p.pattern.update(cx, |s, cx| s.set_value("$e$.unwrap()", window, cx));
        p.rule.update(cx, |s, cx| s.set_value(name, window, cx));
    });
    rig.cx.run_until_parked();
    panel.update(&mut rig.cx, |p, cx| p.save(cx));
    let mut said = String::new();
    rig.until("the answer", |cx| {
        said = panel.read_with(cx, |p, _| p.error.clone().unwrap_or_else(|| p.summary().to_owned()));
        said.starts_with("Saved") || said.contains("profile")
    });
    (machine, folder, rig, said)
}

#[gpui_kit::test]
fn an_inspection_is_saved_where_the_other_machine_looks_for_it(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, folder, rig, said) = save_inspection(cx, "[inspections]\nprofile = \"project\"\n", "No unwrap");
    assert!(said.starts_with("Saved No unwrap"), "{said}");
    assert!(std::fs::read_to_string(folder.join(".openidea/settings.toml")).unwrap().contains("structural:No unwrap"));
    drop(rig);
    machine.runtime.shutdown_background();
}

#[gpui_kit::test]
fn an_inspection_is_not_saved_to_the_user_settings_of_this_machine(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (machine, _, rig, said) = save_inspection(cx, "", "No unwrap");
    assert!(said.contains("profile of this project"), "{said}");
    let here = std::fs::read_to_string(rig.dir.path().join("local/config/settings.toml")).unwrap_or_default();
    assert!(!here.contains("No unwrap"), "{here}");
    machine.runtime.shutdown_background();
}

/// Puts a `wsl.exe` on the `PATH` that runs the commands for the distribution `Test-1.0` on this machine, after a
/// notice in UTF-16 as the real one prints it. `special` is a shell script that sees the command first.
fn stand_in_for_wsl(dir: &Path, special: &str) {
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let script = format!(
        r#"#!/bin/sh
[ "$1 $2 $3" = "-d Test-1.0 --exec" ] || {{ echo "unexpected arguments: $*" >&2; exit 2; }}
shift 3
printf 'w\000s\000l\000\r\000\n\000'
{special}
exec "$@"
"#
    );
    ide_core::script::write_executable_script(&bin.join("wsl.exe"), script);
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
    );
    // SAFETY: see `temp`.
    unsafe { std::env::set_var("PATH", path.unwrap()) };
}

fn open_in_wsl(cx: &mut TestAppContext, dir: tempfile::TempDir, folder: &Path) -> Rig {
    let mut dialog =
        connect_dialog(cx, &dir, |cx| ide_gpui::infra::remote::open_with_distros(vec!["Test-1.0".into()], cx));
    let through = dialog.debug_bounds("remote-through").unwrap();
    assert!(dialog.debug_bounds("remote-host").is_some(), "SSH comes first");
    dialog.simulate_click(point(through.left() + px(65.), through.center().y), Modifiers::default());
    dialog.run_until_parked();
    assert!(dialog.debug_bounds("remote-host").is_none() && dialog.debug_bounds("remote-distro").is_some());
    fill(&mut dialog, "remote-path", folder.parent().unwrap().to_str().unwrap());
    click(&mut dialog, "remote-browse");
    let mut dialog = wait(cx, "the folders", |cx| window_with(cx, "remote-folders"));
    fill(&mut dialog, "remote-path", folder.to_str().unwrap());
    click(&mut dialog, "remote-connect");
    trusted(cx, dir)
}

#[gpui_kit::test]
fn a_folder_in_a_wsl_distribution_is_edited_and_survives_lost_connections(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let folder = project(dir.path());
    let machine = Machine::start(dir.path());
    let special = format!(
        r#"case "$*" in
  *--attach*) export {RELAY}='{}'; exec 3>&1 >/dev/null; exec '{}' --exact remote::relay --nocapture ;;
  *"uname -sm"*) echo openidea-answer:; echo Test box; echo /opt/openidea-server; exit ;;
esac"#,
        dir.path().join("server.sock").display(),
        std::env::current_exe().unwrap().display(),
    );
    stand_in_for_wsl(dir.path(), &special);
    let mut rig = open_in_wsl(cx, dir, &folder);
    let label = rig.ws.read_with(&rig.cx, |w, cx| w.remote().unwrap().read(cx).label());
    assert_eq!(label, "WSL: Test-1.0");
    walk(&mut rig, &folder, &folder, || machine.drop_connections(), true);
    machine.runtime.shutdown_background();
}

/// The same with a built `openidea-server`, which it installs in the "distribution".
#[gpui_kit::test]
#[ignore = "needs OPENIDEA_SERVER_BINARY"]
fn a_real_server_in_a_wsl_distribution(cx: &mut TestAppContext) {
    assert!(std::env::var_os("OPENIDEA_SERVER_BINARY").is_some(), "OPENIDEA_SERVER_BINARY is not set");
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let folder = project(dir.path());
    let home = dir.path().join("server-home");
    std::fs::create_dir(&home).unwrap();
    let special = format!("export HOME='{}' OPENIDEA_SERVER_IDLE_TIMEOUT_SECONDS=5", home.display());
    stand_in_for_wsl(dir.path(), &special);
    let mut rig = open_in_wsl(cx, dir, &folder);
    let _server = Daemon(home);
    let cut = || {
        let list = std::process::Command::new("ps").args(["-eo", "pid=,args="]).output().unwrap().stdout;
        let list = String::from_utf8_lossy(&list).into_owned();
        let relays = list.lines().filter(|l| l.contains("--attach") && l.contains(folder.to_str().unwrap()));
        for pid in relays.map(|l| l.split_whitespace().next().unwrap().parse().unwrap()) {
            // SAFETY: a process of this test: its folder is in the arguments.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    };
    walk(&mut rig, &folder, &folder, cut, true);
}

/// A real server that sees the project and its home at paths this machine does not have: what a window takes from its own
/// disk instead of asking is missing here, where the other tests of this file share one disk with their server.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
#[ignore = "needs OPENIDEA_SERVER_BINARY and user namespaces"]
fn a_project_at_a_path_that_only_the_other_machine_has(cx: &mut TestAppContext) {
    assert!(std::env::var_os("OPENIDEA_SERVER_BINARY").is_some(), "OPENIDEA_SERVER_BINARY is not set");
    if !ide_core::needs::works("user-namespaces", "unshare", &["-rm", "mount", "-t", "tmpfs", "none", "/mnt"]) {
        return;
    }
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let (here, server_home) = (project(dir.path()), dir.path().join("server-home"));
    std::fs::create_dir(&server_home).unwrap();
    std::fs::create_dir(here.join("acme")).unwrap();
    std::fs::write(here.join("main.py"), "import acme.gone\nimport requests\n").unwrap();
    let (folder, home) = (Path::new("/mnt/there"), Path::new("/mnt/home"));
    // Every command of the "distribution" gets a `/mnt` of its own; the folders behind it are the test's.
    let special = format!(
        r#"export HOME='{0}' TMPDIR='{0}' OPENIDEA_SERVER_IDLE_TIMEOUT_SECONDS=5
exec unshare -rm sh -c 'mount -t tmpfs none /mnt && mkdir /mnt/there /mnt/home && mount --bind "$0" /mnt/there \
  && mount --bind "$1" /mnt/home && shift && exec "$@"' '{1}' '{2}' "$@""#,
        home.display(),
        here.display(),
        server_home.display(),
    );
    stand_in_for_wsl(dir.path(), &special);
    let mut rig = open_in_wsl(cx, dir, folder);
    let _server = Daemon(home.to_owned());
    assert!(!folder.exists() && !home.exists(), "the paths exist on this machine, too");

    let view = open(&mut rig, &folder.join("note.txt"));
    type_at_start(&mut rig, &view, "one ");
    save(&mut rig, &view, &here.join("note.txt"), "one text\n");

    // New Folder makes it over there, and Gradle gets its init script from a file over there.
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(folder.join("note.txt"), cx);
            t.new_item(true, window, cx);
        })
    });
    let name = tree.read_with(&rig.cx, |t, _| t.inline_input()).expect("the name of the folder");
    rig.cx.update(|window, cx| {
        name.update(cx, |name, cx| {
            name.set_value("made", window, cx);
            cx.emit(gpui_kit::base::input::InputEvent::PressEnter { secondary: false, shift: false });
        })
    });
    rig.until("the new folder", |_| here.join("made").is_dir());
    let run = serde_json::from_value(serde_json::json!({
        "id": "run", "name": "run", "kind": "gradle", "command": "gradle", "args": ["run"], "cwd": null, "env": {},
        "detected": false, "isTest": false, "debugAdapter": null,
    }))
    .unwrap();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (script, answer) = std::sync::mpsc::channel();
    rig.cx.update(|_, cx| {
        let marked = backend.call(cx, |host, w| async move {
            let run = ide_gpui::lang::jvm::jvmagent::with_run_token(&host, &w, run).await;
            let environment = ide_host::ops::run::run_system_env(&host).await?;
            script.send((run.args[1].clone(), environment["HOME"].clone())).ok();
            Ok(())
        });
        marked.detach();
    });
    let mut made = None;
    rig.until("the init script", |_| {
        made = made.take().or(answer.try_recv().ok());
        made.is_some()
    });
    let (script, inherited) = made.unwrap();
    assert!(Path::new(&script).starts_with(home), "the script of a Gradle run is on this machine");
    assert_eq!(Path::new(&inherited), home, "runs inherit the environment of their machine");

    // The project's own package is not offered from PyPI, another one is.
    let view = open_at(&mut rig, folder, "main.py", "import acme");
    let unresolved = |module: &str| ide_core::Diagnostic {
        range: ide_core::Range::default(),
        severity: ide_core::Severity::Warning,
        message: format!("Import \"{module}\" could not be resolved"),
        source: Some("basedpyright".into()),
        code: Some("reportMissingImports".into()),
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let problems = vec![unresolved("acme.gone"), unresolved("requests")];
    intel.update(&mut rig.cx, |i, cx| i.publish(folder.join("main.py"), "test", problems, cx));
    rig.cx.simulate_keystrokes("alt-enter");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let offered = |cx: &VisualTestContext| -> Vec<String> {
        state.read_with(cx, |s, _| {
            let items = s.code_action_menu_state().items.iter().map(|i| i.action.title.clone());
            items.filter(|title| title.starts_with("Install package")).collect()
        })
    };
    rig.until_clocked("the offer", |cx| !offered(cx).is_empty());
    assert_eq!(offered(&rig.cx), ["Install package requests"]);
    rig.cx.simulate_keystrokes("escape");

    // The iOS Tools window reads the files over there.
    std::fs::write(here.join("Podfile"), "target 'App' do\n  pod 'Net', '~> 5.8'\nend\n").unwrap();
    let ios = rig.ws.read_with(&rig.cx, |w, _| w.ios_tools());
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::shell::workspace::ToolId::IosTools, cx));
        ios.update(cx, |t, cx| t.reload(cx));
    });
    rig.until("the pods", |cx| ios.read_with(cx, |t, _| t.visible_rows().iter().any(|r| r == "  Net | ~> 5.8")));

    // Unsaved text is kept with the permissions of the file over there.
    let script = here.join("run.sh");
    std::fs::write(&script, "echo\n").unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o750)).unwrap();
    let view = open(&mut rig, &folder.join("run.sh"));
    type_at_start(&mut rig, &view, "one ");
    let kept = recovered(&mut rig, &folder.join("run.sh"));
    assert_eq!(kept.mode, Some(0o750));
    save(&mut rig, &view, &script, "one echo\n");

    // A picture of the project is attached as it is over there.
    std::fs::write(here.join("logo.png"), "there").unwrap();
    let agent = rig.ws.read_with(&rig.cx, |w, _| w.agent_panel());
    agent.update(&mut rig.cx, |a, cx| a.attach_paths(vec![folder.join("logo.png")], cx));
    let panel = agent.clone();
    rig.until("the picture", |cx| panel.read_with(cx, |a, _| !a.images.is_empty() || a.error.is_some()));
    let attached = agent.read_with(&rig.cx, |a, _| (a.error.clone(), a.images.first().map(|i| i.data.clone())));
    assert_eq!(attached, (None, Some(base64::engine::general_purpose::STANDARD.encode("there"))));

    // A generated request goes to the scratch files over there.
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.generate_url_request("http://host.test/a", window, cx)));
    rig.until("the request", |cx| {
        let view = ws.read_with(cx, |w, cx| w.active_editor(cx));
        view.is_some_and(|v| v.read_with(cx, |v, cx| v.path.starts_with(home) && v.text(cx).contains("host.test/a")))
    });

    // A Diesel migration is made where the diesel.toml over there says.
    std::fs::write(here.join("diesel.toml"), "[migrations_directory]\ndir = \"sql\"\n").unwrap();
    rig.cx.update(|window, cx| {
        window.dispatch_action(Box::new(ide_gpui::lang::rust::diesel::NewDieselMigration), cx);
    });
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the question for a name", |cx| {
        overlay.read_with(cx, |o, _| {
            o.title() == Some("New Diesel Migration") && o.body().unwrap().contains("/mnt/there/sql")
        })
    });
    rig.cx.simulate_input("add_users");
    rig.until_clocked("the check of the name", |cx| {
        overlay.read_with(cx, |o, cx| o.verdict(cx).is_some_and(|(_, allowed)| allowed))
    });
    rig.cx.simulate_keystrokes("enter");
    rig.until("the migration", |cx| {
        let view = ws.read_with(cx, |w, cx| w.active_editor(cx));
        view.is_some_and(|v| {
            v.read_with(cx, |v, _| v.path.starts_with(folder.join("sql")) && v.path.ends_with("up.sql"))
        })
    });
    let made = std::fs::read_dir(here.join("sql")).unwrap().next().unwrap().unwrap().path();
    assert!(made.to_str().unwrap().ends_with("_add_users") && made.join("down.sql").is_file(), "{made:?}");

    // Rename and Move in the Project tree, and Undo of the move.
    let (tree, overlay) = ws.read_with(&rig.cx, |w, _| (w.tree().clone(), w.overlay().clone()));
    let choose = |rig: &mut Rig, file: &str| {
        rig.cx.update(|_, cx| tree.update(cx, |t, cx| t.select(folder.join(file), cx)));
    };
    // Cut and Paste of the tree's menu, by their numbers.
    const CUT: usize = 2;
    const PASTE: usize = 4;
    let run = |rig: &mut Rig, command: usize| {
        rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.run_command(command, window, cx)));
        rig.cx.run_until_parked();
    };
    choose(&mut rig, "note.txt");
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.rename_selected(window, cx)));
    let name = overlay.read_with(&rig.cx, |o, _| o.input().cloned()).expect("the new name");
    rig.cx.update(|window, cx| {
        name.update(cx, |name, cx| name.set_value("renamed.txt", window, cx));
        overlay.update(cx, |o, cx| o.choose("Rename", window, cx));
    });
    rig.until("the rename", |_| here.join("renamed.txt").is_file() && !here.join("note.txt").exists());
    choose(&mut rig, "renamed.txt");
    run(&mut rig, CUT);
    choose(&mut rig, "acme");
    run(&mut rig, PASTE);
    rig.until("the move", |_| here.join("acme/renamed.txt").is_file() && !here.join("renamed.txt").exists());
    // Undo is armed once the tree has the host's answer.
    rig.settle(Duration::from_millis(500));
    rig.cx.update(|window, cx| {
        ws.update(cx, |w, cx| w.show_tool(ToolId::Project, cx));
        let focus = gpui_kit::Focusable::focus_handle(tree.read(cx), cx);
        window.focus(&focus, cx);
        window.refresh();
    });
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(gpui_kit::base::input::Undo);
    rig.until("the undo", |_| here.join("renamed.txt").is_file() && !here.join("acme/renamed.txt").exists());
    assert!(!folder.exists() && !home.exists(), "nothing was written here");
}

/// The same against the system's sshd and a built `openidea-server`, which it installs on the host.
#[gpui_kit::test]
#[ignore = "needs /usr/sbin/sshd and OPENIDEA_SERVER_BINARY"]
fn a_project_on_a_real_ssh_host(cx: &mut TestAppContext) {
    assert!(std::env::var_os("OPENIDEA_SERVER_BINARY").is_some(), "OPENIDEA_SERVER_BINARY is not set");
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let folder = project(dir.path());
    let ssh = dir.path().join("local/home/.ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    let at = dir.path();
    let key = |path: &Path| {
        let mut keygen = std::process::Command::new("ssh-keygen");
        assert!(keygen.args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(path).status().unwrap().success());
    };
    key(&at.join("host_key"));
    key(&ssh.join("id"));
    std::fs::copy(ssh.join("id.pub"), at.join("authorized_keys")).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let user = String::from_utf8(std::process::Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
    std::fs::write(
        ssh.join("config"),
        format!(
            "Host box\n  HostName 127.0.0.1\n  Port {port}\n  User {}\n  IdentityFile {}\n",
            user.trim(),
            ssh.join("id").display()
        ),
    )
    .unwrap();
    let home = at.join("server-home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(
        at.join("sshd_config"),
        format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {0}/host_key\nAuthorizedKeysFile {0}/authorized_keys\n\
             PidFile none\nStrictModes no\nUsePAM no\nPermitRootLogin yes\nSubsystem sftp internal-sftp\n\
             SetEnv HOME={0}/server-home OPENIDEA_SERVER_IDLE_TIMEOUT_SECONDS=5\n",
            at.display()
        ),
    )
    .unwrap();
    struct Sshd(std::process::Child);
    impl Sshd {
        /// Ends the sessions of the connections, not the listening server. A connection has a process of its own below
        /// the one sshd started for it; that one goes on without its parent and keeps the connection.
        fn cut(&self) {
            let list = std::process::Command::new("ps").args(["-eo", "pid=,ppid=,args="]).output().unwrap().stdout;
            let list = String::from_utf8_lossy(&list);
            let below = |parents: &[i32]| -> Vec<i32> {
                let fields = list.lines().map(|line| line.split_whitespace().collect::<Vec<_>>());
                let sshd = fields.filter(|f| f.get(2).is_some_and(|name| name.contains("sshd")));
                let ids = sshd.map(|f| (f[0].parse().unwrap(), f[1].parse().unwrap()));
                ids.filter(|(_, parent)| parents.contains(parent)).map(|(id, _)| id).collect()
            };
            let connections = below(&[self.0.id() as i32]);
            for id in below(&connections).into_iter().chain(connections) {
                // SAFETY: a descendant of the sshd this test started.
                unsafe { libc::kill(id, libc::SIGKILL) };
            }
        }
    }
    impl Drop for Sshd {
        fn drop(&mut self) {
            self.cut();
            self.0.kill().ok();
            self.0.wait().ok();
        }
    }
    let log = std::fs::File::create(at.join("sshd.log")).unwrap();
    let sshd = std::process::Command::new("/usr/sbin/sshd")
        .args(["-D", "-e", "-f"])
        .arg(at.join("sshd_config"))
        .stderr(log)
        .spawn()
        .unwrap();
    let sshd = Sshd(sshd);
    let end = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "sshd: {}", std::fs::read_to_string(at.join("sshd.log")).unwrap());
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut rig = connect(cx, dir, "box", None, &folder);
    let server = Daemon(rig.dir.path().join("server-home"));
    walk(&mut rig, &folder, &folder, || sshd.cut(), true);

    // A server started again gives out the ids of its documents anew.
    let file = folder.join("note.txt");
    let view = open(&mut rig, &file);
    type_at_start(&mut rig, &view, "kept ");
    server.stop();
    let (ws, term) = (rig.ws.clone(), rig.ws.read_with(&rig.cx, |w, _| w.terminal().clone()));
    rig.until("the notice", |cx| ws.read_with(cx, |w, cx| !w.remote().unwrap().read(cx).is_connected()));
    rig.until_clocked("the new server", |cx| ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected()));
    save(&mut rig, &view, &file, "kept two one text\n");
    rig.until("the end of the shell", |cx| term.read_with(cx, |t, _| t.exit_code(0).is_some()));
    let settings = ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let scope = ide_workspace::SettingsScope::Global;
    settings.global_settings.set(scope, "general.closeRemoteWindow", "stop".into()).unwrap();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.close_window(window, cx)));
    wait(cx, "the end of the server", |cx| (cx.windows().is_empty() && !server.running()).then_some(()));
    drop(sshd);
}

/// The `openidea-server` daemon with this home. It goes on while a shell runs in it.
struct Daemon(PathBuf);

impl Daemon {
    fn running(&self) -> bool {
        !self.pids().is_empty()
    }

    fn pids(&self) -> Vec<i32> {
        let list = std::process::Command::new("ps").args(["-eo", "pid=,args="]).output().unwrap().stdout;
        let home = self.0.to_str().unwrap();
        let list = String::from_utf8_lossy(&list);
        let daemons = list.lines().filter(|l| l.contains("--daemon") && l.contains(home));
        daemons.map(|l| l.split_whitespace().next().unwrap().parse().unwrap()).collect()
    }

    fn stop(&self) {
        for pid in self.pids() {
            // SAFETY: a process of this test: its folder is in the arguments.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reopen in Container on a real Docker daemon. `OPENIDEA_TEST_IMAGE` is an image of this machine's architecture and
/// a compatible libc; `devcontainer` is on the PATH.
#[gpui_kit::test]
#[ignore = "needs Docker, the Dev Containers CLI, OPENIDEA_TEST_IMAGE and OPENIDEA_SERVER_BINARY"]
fn a_project_reopened_in_its_container(cx: &mut TestAppContext) {
    let image = std::env::var("OPENIDEA_TEST_IMAGE").unwrap();
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let home = temp();
    let config = format!(r#"{{"image": "{image}", "runArgs": ["--network=host", "--init"], "remoteUser": "root"}}"#);
    let files: &[(&str, &[u8])] = &[("note.txt", b"text\n"), (".devcontainer/devcontainer.json", config.as_bytes())];
    let mut local = common::rig_with(cx, files);
    local.trust();
    let folder = local.project().canonicalize().unwrap();
    struct Container(PathBuf);
    impl Container {
        fn ids(&self) -> Vec<String> {
            let label = format!("label=devcontainer.local_folder={}", self.0.display());
            let out = std::process::Command::new("docker").args(["ps", "-aq", "--filter", &label]).output().unwrap();
            String::from_utf8(out.stdout).unwrap().lines().map(str::to_owned).collect()
        }
        fn run(&self, args: &[&str]) {
            assert!(std::process::Command::new("docker").args(args).args(self.ids()).status().unwrap().success());
        }
    }
    impl Drop for Container {
        fn drop(&mut self) {
            for id in self.ids() {
                std::process::Command::new("docker").args(["rm", "-f", &id]).output().ok();
            }
        }
    }
    let container = Container(folder.clone());
    local.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::shell::menus::ReopenInContainer), cx));
    let mut dialog = wait(cx, "the trust question", |cx| window_with(cx, "accept-remote"));
    click(&mut dialog, "accept-remote");
    let mut rig = opened(cx, home);
    let inside = Path::new("/workspaces").join(folder.file_name().unwrap());
    walk(&mut rig, &inside, &folder, || container.run(&["restart", "-t", "0"]), false);
}
