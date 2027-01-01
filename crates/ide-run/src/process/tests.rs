use super::*;
use crate::RunConfig;
#[cfg(windows)]
use crate::process::environment::apply_env;
use crate::process::environment::launch_env;
use crate::process::exit::Exit;
#[cfg(windows)]
use crate::process::invocation::invocation_in;
#[cfg(unix)]
use crate::process::invocation::{Invocation, sh_for_unexecutable};
use crate::process::invocation::{quote_for, resolve_program, resolve_program_in, shell_invocation};
use crate::process::output::{Msg, OUTPUT_QUEUE_CHUNKS, READ_BUF, RunOutputState, Stream, output_queue, spawn_reader};
use crate::process::pump::spawn_pump;
#[cfg(unix)]
use crate::process::stop::kill_tree;
use crate::process::utf8::OutputDecoder;
use ide_core::RunId;
use parking_lot::Mutex;
use std::collections::BTreeMap;
#[cfg(windows)]
use std::ffi::OsStr;
use std::io::Read;
#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
#[cfg(any(unix, windows))]
use std::process::Command;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

#[cfg(unix)]
static KILL_TRACE: Mutex<Vec<(libc::pid_t, libc::c_int)>> = Mutex::new(Vec::new());
#[cfg(unix)]
static KILL_TRACE_LOCK: Mutex<()> = Mutex::new(());

#[cfg(unix)]
pub(super) fn record_kill(pid: libc::pid_t, sig: libc::c_int) {
    KILL_TRACE.lock().push((pid, sig));
}

#[cfg(unix)]
fn take_kill_trace() -> Vec<(libc::pid_t, libc::c_int)> {
    std::mem::take(&mut *KILL_TRACE.lock())
}

#[cfg(unix)]
fn test_entry(pid: Option<u32>) -> Arc<Entry> {
    Arc::new(Entry {
        project_root: PathBuf::from("."),
        test_reports: None,
        id: RunId::next(),
        config: bare_config(BTreeMap::new()),
        config_id: "t".into(),
        name: "t".into(),
        pid: Mutex::new(pid),
        stdin: Mutex::new(None),
        pty: None,
        #[cfg(windows)]
        job: None,
        stop: None,
        output: Mutex::new(RunOutputState::new(Arc::new(|_| {}))),
        sink: Mutex::new(Arc::new(|_| {})),
        exited: AtomicBool::new(false),
        code: Mutex::new(None),
        stopping: AtomicBool::new(false),
        stop_done: Mutex::new(None),
        #[cfg(unix)]
        daemon_app: DaemonApp::default(),
    })
}

#[cfg(unix)]
fn spawn_group_leader(program: &str, args: &[&str]) -> std::process::Child {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd.process_group(0);
    cmd.spawn().expect(program)
}

#[cfg(unix)]
#[test]
fn scripts_without_the_execute_bit_run_through_sh() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("gradlew");
    std::fs::write(&script, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).unwrap();
    let inv = || Invocation {
        program: script.clone(),
        args: vec!["build".into()],
        raw_args: false,
        shell: false,
        display: "./gradlew build".into(),
    };
    let mut plain = inv();
    sh_for_unexecutable(&mut plain);
    assert_eq!(plain.program, PathBuf::from("/bin/sh"));
    assert_eq!(plain.args, [script.to_string_lossy().as_ref(), "build"]);
    assert_eq!(plain.display, "./gradlew build");
    ide_core::script::make_executable(&script);
    let mut executable = inv();
    sh_for_unexecutable(&mut executable);
    assert_eq!(executable.program, script);
    // Not a `#!` script (a binary that lost its mode): left to fail as it is.
    std::fs::write(&script, b"\x7fELF").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut binary = inv();
    sh_for_unexecutable(&mut binary);
    assert_eq!(binary.program, script);
}

fn bare_config(env: BTreeMap<String, String>) -> RunConfig {
    RunConfig {
        id: "c".into(),
        name: "c".into(),
        kind: "npm".into(),
        command: "npm".into(),
        args: vec!["run".into(), "start".into()],
        cwd: None,
        env,
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

#[test]
fn quote_leaves_plain_windows_paths_unquoted() {
    let win_python = r"C:\project\.venv\Scripts\python.exe";
    assert_eq!(quote_for(win_python, true), win_python);
    assert_eq!(quote_for(win_python, false), format!("'{win_python}'"));
    assert_eq!(quote_for(r"C:\Program Files\Python\python.exe", true), r#""C:\Program Files\Python\python.exe""#);
    assert_eq!(quote_for("a|b", true), r#""a|b""#);
    assert_eq!(quote_for("", true), r#""""#);
}

#[test]
fn a_run_inherits_the_path_used_to_resolve_its_program() {
    let dir = tempfile::tempdir().unwrap();
    let config = bare_config(BTreeMap::new());
    let env = launch_env(dir.path(), &config).unwrap();
    let path = env.vars.get("PATH").expect("child PATH");
    let search = crate::process::wrap::search_path_in(&config, dir.path());
    assert_eq!(path, search.to_str().unwrap());
}

#[test]
fn an_explicit_path_override_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let config = bare_config(BTreeMap::from([("Path".into(), r"C:\tools".into())]));
    let env = launch_env(dir.path(), &config).unwrap();
    assert_eq!(env.vars.get(crate::config::envfile::path_key("Path")).map(String::as_str), Some(r"C:\tools"));
    assert_eq!(env.vars.keys().filter(|k| k.eq_ignore_ascii_case("PATH")).count(), 1);
}

#[cfg(windows)]
#[test]
fn conda_uses_one_windows_path_for_lookup_and_the_child() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let custom = root.join("tools");
    let prefix = root.join("envs").join("chosen");
    let python = prefix.join("python.exe");
    std::fs::create_dir(&custom).unwrap();
    std::fs::write(custom.join("uv.exe"), "").unwrap();
    std::fs::write(root.join(".env"), "PATH=old-tools\nPath=new-tools\nREAD_BACK=${path}\n").unwrap();
    let mut config = bare_config(BTreeMap::from([("Path".into(), custom.to_string_lossy().into_owned())]));
    config.kind = "pytest".into();
    config.command = "uv.exe".into();
    config.args = vec!["run".into(), "pytest".into()];
    config.extras.env_files = vec![".env".into()];
    config.extras.include_system_env = false;

    let mut env = launch_env(root, &config).unwrap();
    assert_eq!(env.vars["READ_BACK"], "new-tools");
    crate::scripting::python_path::activate_conda(&mut env.vars, &prefix, false, |_| false).unwrap();
    let search = OsStr::new(&env.vars["PATH"]);
    let paths: Vec<_> = std::env::split_paths(search).collect();
    assert!(paths.contains(&prefix.join("Library").join("bin")));
    assert_eq!(paths.first(), Some(&prefix));
    assert_eq!(paths.last(), Some(&custom));
    assert!(!paths.iter().any(|p| p == Path::new("old-tools") || p == Path::new("new-tools")));

    let wrapper = invocation_in(&config, root, Some(search), Some(&python));
    assert_eq!(wrapper.program, custom.join("uv.exe"));
    assert_eq!(wrapper.args, ["run", "pytest"]);
    let mut command = Command::new(wrapper.program);
    apply_env(&mut command, &env);
    let path: Vec<_> = command.get_envs().filter(|(key, _)| key.eq_ignore_ascii_case("PATH")).collect();
    assert_eq!(path, [(OsStr::new("PATH"), Some(search))]);

    config.command = "PyTest.EXE".into();
    config.args = vec!["tests".into()];
    let pytest = invocation_in(&config, root, Some(search), Some(&python));
    assert_eq!(pytest.program, python);
    assert_eq!(pytest.args, ["-m", "pytest", "tests"]);
}

#[test]
fn shell_lines_use_cmd_verbatim_on_windows() {
    let line = r#"(if not exist "C:\T\openidea-run" mkdir "C:\T\openidea-run") && "C:\Program Files\rustc.exe" -o "C:\T\openidea-run\hi.exe" hi.rs"#;
    let inv = shell_invocation(line, true, Some(r"C:\Windows\system32\cmd.exe".into()));
    assert_eq!(inv.program, PathBuf::from(r"C:\Windows\system32\cmd.exe"));
    assert_eq!(inv.args, ["/D", "/S", "/C", &format!("\"{line}\"")]);
    assert!(inv.raw_args);
    assert_eq!(inv.display, line);
    assert_eq!(shell_invocation("dir", true, None).program, PathBuf::from("cmd.exe"));
    assert_eq!(shell_invocation("dir", true, Some(String::new())).program, PathBuf::from("cmd.exe"));

    let unix = shell_invocation("mkdir -p /tmp/x && cc -o /tmp/x/a a.c", false, None);
    assert_eq!(unix.program, PathBuf::from("/bin/sh"));
    assert_eq!(unix.args, ["-c", "mkdir -p /tmp/x && cc -o /tmp/x/a a.c"]);
    assert!(!unix.raw_args);
}

#[test]
fn resolves_bare_names_through_pathext_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("kotlinc.bat"), "@echo off\n").unwrap();
    let cwd = dir.path();
    let path = std::env::join_paths([&bin]).unwrap().to_string_lossy().into_owned();
    // Windows environment keys are case-insensitive (`Path`).
    let config = |env: BTreeMap<String, String>| RunConfig {
        id: "c".into(),
        name: "c".into(),
        kind: "maven".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: None,
        env,
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let config = config(BTreeMap::from([("Path".to_owned(), path)]));
    assert_eq!(resolve_program("kotlinc", cwd, &config, true), bin.join("kotlinc.bat"));
    // An activated Conda environment still wins when the working directory contains a Python.
    for dir in [cwd, bin.as_path()] {
        std::fs::write(dir.join("python.exe"), "").unwrap();
    }
    let activated = std::env::join_paths([&bin]).unwrap();
    assert_eq!(resolve_program("python.exe", cwd, &config, true), cwd.join("python.exe"));
    assert_eq!(resolve_program_in("python.exe", cwd, &config, true, Some(&activated)), bin.join("python.exe"));
    assert_eq!(resolve_program_in("python", cwd, &config, true, Some(&activated)), bin.join("python.exe"));
    // Project wrappers win over an identically named launcher on PATH on Windows only.
    for name in ["gradlew.bat", "mvnw.cmd"] {
        std::fs::write(cwd.join(name), "@echo off\n").unwrap();
        std::fs::write(bin.join(name), "@echo off\n").unwrap();
        assert_eq!(resolve_program(name, cwd, &config, true), cwd.join(name));
        assert_eq!(resolve_program(name, cwd, &config, false), bin.join(name));
        let bare = name.split('.').next().unwrap();
        assert_eq!(resolve_program(bare, cwd, &config, true), cwd.join(name));
        assert_eq!(resolve_program(bare, cwd, &config, false), PathBuf::from(bare));
        std::fs::remove_file(cwd.join(name)).unwrap();
        std::fs::create_dir(cwd.join(name)).unwrap();
        assert_eq!(resolve_program(name, cwd, &config, true), bin.join(name));
        assert_eq!(resolve_program(bare, cwd, &config, true), bin.join(name));
    }
    // An extensionless file is not runnable on Windows: only PATHEXT candidates count,
    // and directories are ignored.
    std::fs::write(cwd.join("local-tool"), "tool").unwrap();
    std::fs::write(cwd.join("local-tool.exe"), "tool").unwrap();
    assert_eq!(resolve_program("local-tool", cwd, &config, true), cwd.join("local-tool.exe"));
    assert_eq!(resolve_program("local-tool", cwd, &config, false), PathBuf::from("local-tool"));
    std::fs::remove_file(cwd.join("local-tool")).unwrap();
    assert_eq!(resolve_program("local-tool", cwd, &config, true), cwd.join("local-tool.exe"));
    std::fs::remove_file(cwd.join("local-tool.exe")).unwrap();
    std::fs::create_dir(cwd.join("local-tool")).unwrap();
    std::fs::create_dir(cwd.join("local-tool.exe")).unwrap();
    assert_eq!(resolve_program("local-tool", cwd, &config, true), PathBuf::from("local-tool"));
    // Not found: left to the OS (`command not found` at spawn).
    assert_eq!(resolve_program("nope", cwd, &config, true), PathBuf::from("nope"));
    // Unix: extensionless names only (`kotlinc.bat` does not match `kotlinc`).
    assert_eq!(resolve_program("kotlinc", cwd, &config, false), PathBuf::from("kotlinc"));
    // Relative paths resolve against the run directory on every platform.
    assert_eq!(resolve_program("./gradlew", cwd, &config, true), cwd.join("./gradlew"));
    let build = cwd.join("build");
    std::fs::create_dir_all(build.join("sub")).unwrap();
    for (saved, script) in [("./gradlew", "gradlew.bat"), ("./mvnw", "mvnw.cmd"), ("sub/gradlew", "gradlew.bat")] {
        assert_eq!(resolve_program(saved, &build, &config, true), build.join(saved));
        let on_disk = build.join(saved).with_file_name(script);
        std::fs::write(&on_disk, "@echo off\n").unwrap();
        assert_eq!(resolve_program(saved, &build, &config, true), on_disk);
        assert_eq!(resolve_program(saved, &build, &config, false), build.join(saved));
    }
    let sub = build.join("sub");
    assert_eq!(resolve_program("../gradlew", &sub, &config, true), sub.join("../gradlew.bat"));
    assert_eq!(resolve_program("../gradlew", &sub, &config, false), sub.join("../gradlew"));
    assert_eq!(resolve_program(".venv/bin/python", cwd, &config, false), cwd.join(".venv/bin/python"));
}

/// A pipe stand-in that counts the bytes taken from it.
#[cfg(unix)]
struct Counted<R> {
    inner: R,
    taken: Arc<AtomicUsize>,
}

#[cfg(unix)]
impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.taken.fetch_add(n, Ordering::SeqCst);
        Ok(n)
    }
}

#[cfg(unix)]
#[test]
fn a_slow_pump_holds_a_flooding_process_back_instead_of_queueing_its_output() {
    const LINES: usize = 2_000_000;
    // (Not `seq`: macOS prints large numbers in exponent form.)
    let mut child = Command::new("awk")
        .arg(format!("BEGIN{{for(i=1;i<={LINES};i++)print i}}"))
        .stdout(Stdio::piped())
        .spawn()
        .expect("awk");
    let taken = Arc::new(AtomicUsize::new(0));
    let pipe = Counted { inner: child.stdout.take().unwrap(), taken: taken.clone() };
    let (tx, rx) = output_queue();
    spawn_reader(RunId::next(), Stream::Stdout, pipe, tx, None).unwrap();
    let (mut received, mut peak, mut all) = (0usize, 0usize, Vec::new());
    loop {
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(Msg::Data(stream, bytes)) => {
                assert!(stream == Stream::Stdout);
                // Read from the pipe but not yet handled: the queue, plus the chunk the
                // reader holds while it waits for room, plus the one just received.
                peak = peak.max(taken.load(Ordering::SeqCst) - received);
                received += bytes.len();
                all.extend_from_slice(&bytes);
                // A console that cannot keep up with the process.
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(Msg::Exited(_)) => unreachable!("only the waiter sends the exit"),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("the reader stalled"),
        }
    }
    assert!(child.wait().unwrap().success());
    let bound = (OUTPUT_QUEUE_CHUNKS + 2) * READ_BUF;
    assert!(peak <= bound, "{peak} bytes queued ahead of the pump, more than {bound}");
    let expected: String = (1..=LINES).map(|n| format!("{n}\n")).collect();
    assert!(all == expected.as_bytes(), "the output arrived incomplete or out of order");
}

/// Endless output (cut at a size an unbounded queue could still hold in a test) that
/// reports when it is dropped, which is when the reader thread owning it ends.
struct Endless {
    served: Arc<AtomicUsize>,
    gone: mpsc::Sender<()>,
}

impl Read for Endless {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.served.load(Ordering::SeqCst) >= 8 * OUTPUT_QUEUE_CHUNKS {
            return Ok(0);
        }
        self.served.fetch_add(1, Ordering::SeqCst);
        buf.fill(b'x');
        Ok(buf.len())
    }
}

impl Drop for Endless {
    fn drop(&mut self) {
        let _ = self.gone.send(());
    }
}

#[test]
fn a_reader_blocked_on_a_full_queue_ends_when_the_pump_is_gone() {
    let served = Arc::new(AtomicUsize::new(0));
    let (gone_tx, gone) = mpsc::channel();
    let (tx, rx) = output_queue();
    spawn_reader(
        RunId::next(),
        Stream::Stdout,
        Endless { served: served.clone(), gone: gone_tx },
        tx,
        #[cfg(unix)]
        None,
    )
    .unwrap();
    // A pump that takes nothing: the queue fills and the reader holds one more chunk.
    let deadline = Instant::now() + Duration::from_secs(30);
    while served.load(Ordering::SeqCst) < OUTPUT_QUEUE_CHUNKS + 1 {
        assert!(Instant::now() < deadline, "the reader never filled the queue");
        std::thread::sleep(Duration::from_millis(1));
    }
    // Time for a reader that does not wait to run ahead.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(served.load(Ordering::SeqCst), OUTPUT_QUEUE_CHUNKS + 1, "the reader ran past the full queue");
    assert!(gone.try_recv().is_err(), "the reader ended while its pump was still there");
    drop(rx);
    gone.recv_timeout(Duration::from_secs(30)).expect("the reader stayed blocked after the pump was gone");
}

fn successful_child_status() -> std::process::ExitStatus {
    if cfg!(windows) {
        std::process::Command::new("cmd").args(["/C", "exit", "0"]).status().expect("exit 0")
    } else {
        std::process::Command::new("true").status().expect("true")
    }
}

/// A descendant that keeps filling the queue after exit must not hold the run past
/// [`EXIT_DRAIN`]. Mirrors `sh -c '(yes) & exit 0'` when the writer outlives the shell.
#[test]
fn drain_deadline_finishes_the_pump_while_output_keeps_arriving() {
    use ide_core::{IdeEvent, SharedSink};
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;

    let (events_tx, events_rx) = mpsc::channel();
    let sink: SharedSink = Arc::new(move |e: IdeEvent| {
        let _ = events_tx.send(e);
    });
    let id = RunId::next();
    let dir = tempfile::tempdir().unwrap();
    let entry = Arc::new(Entry {
        project_root: dir.path().to_path_buf(),
        test_reports: None,
        id,
        config: bare_config(BTreeMap::new()),
        config_id: "t".into(),
        name: "t".into(),
        pid: Mutex::new(None),
        stdin: Mutex::new(None),
        pty: None,
        #[cfg(windows)]
        job: None,
        stop: None,
        output: Mutex::new(RunOutputState::new(Arc::new(|_| {}))),
        sink: Mutex::new(sink),
        exited: AtomicBool::new(false),
        code: Mutex::new(None),
        stopping: AtomicBool::new(false),
        stop_done: Mutex::new(None),
        #[cfg(unix)]
        daemon_app: DaemonApp::default(),
    });
    // A deeper queue than production, so that a flood of output waits behind Exited; ahead of it is no more than
    // the readers can queue, as decoding that is the machine's speed and not the drain.
    let (tx, rx) = mpsc::sync_channel(10_000);
    let chunk = vec![b'y'; READ_BUF];
    // Before the clock starts: starting a program can take seconds on a busy machine.
    let status = successful_child_status();
    std::thread::spawn(move || {
        for _ in 0..OUTPUT_QUEUE_CHUNKS {
            tx.send(Msg::Data(Stream::Stdout, chunk.clone())).expect("data");
        }
        tx.send(Msg::Exited(Exit::Pipes(Ok(status)))).expect("exited");
        loop {
            let _ = tx.send(Msg::Data(Stream::Stdout, chunk.clone()));
        }
    });
    spawn_pump(rx, entry.clone(), [OutputDecoder::for_pipes(None), OutputDecoder::for_pipes(None)], None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match events_rx.recv_timeout(left) {
            Ok(IdeEvent::RunExited { run, code }) if run == id => {
                assert_eq!(code, Some(0));
                assert!(Instant::now() < deadline, "RunExited took longer than 2s");
                return;
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("RunExited did not arrive within 2s"),
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("event channel disconnected"),
        }
    }
}

/// After the leader is reaped the process group is gone. A kill must not fall back
/// to the bare pid: that id may already belong to another process.
#[cfg(unix)]
#[test]
fn kill_tree_does_not_signal_a_pid_after_its_group_is_gone() {
    let mut child = spawn_group_leader("true", &[]);
    let pid = child.id();
    child.wait().expect("reap group leader");
    let entry = test_entry(Some(pid));
    let _trace_guard = KILL_TRACE_LOCK.lock();
    let _ = take_kill_trace();
    kill_tree(&entry, true);
    let trace = take_kill_trace();
    let bare: Vec<_> = trace.iter().copied().filter(|(target, _)| *target == pid as libc::pid_t).collect();
    assert!(bare.is_empty(), "kill_tree signaled pid {pid} after its process group was gone: {trace:?}");
    assert!(
        trace.iter().any(|(target, sig)| *target == -(pid as libc::pid_t) && *sig == libc::SIGKILL),
        "kill_tree should still probe the process group: {trace:?}"
    );
}

/// `run_followup` replaces the build pid. A kill that still uses the reaped id
/// misses the live follow-up and may hit a reused pid.
#[cfg(unix)]
#[test]
fn kill_tree_uses_the_pid_run_followup_stored() {
    let mut first = spawn_group_leader("true", &[]);
    let stale = first.id();
    first.wait().expect("reap build");
    let mut live = spawn_group_leader("sleep", &["30"]);
    let current = live.id();
    let entry = test_entry(Some(stale));
    *entry.pid.lock() = Some(current);
    let _trace_guard = KILL_TRACE_LOCK.lock();
    let _ = take_kill_trace();
    kill_tree(&entry, true);
    let trace = take_kill_trace();
    let _ = live.kill();
    let _ = live.wait();
    let signaled_stale = trace.iter().any(|(target, _)| target.abs() == stale as libc::pid_t);
    let signaled_current = trace.iter().any(|(target, _)| *target == -(current as libc::pid_t));
    assert!(!signaled_stale, "kill_tree signaled the reaped build pid {stale}: {trace:?}");
    assert!(signaled_current, "kill_tree did not signal the follow-up pid {current}: {trace:?}");
}

/// mise's shims set the `JAVA_HOME` of the Java they select, not the one they are given.
#[test]
fn maven_and_gradle_give_the_jdk_of_the_configuration_to_mise() {
    let dir = tempfile::tempdir().unwrap();
    let jdk = dir.path().join("jdk17");
    std::fs::create_dir_all(jdk.join("bin")).unwrap();
    std::fs::write(jdk.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" }), "").unwrap();
    ide_core::project_env::set(
        dir.path(),
        vec![("MISE_DATA_DIR".into(), Some("mise".into())), ("MISE_JAVA_VERSION".into(), None)],
    );
    let selected = |command: &str, args: &[&str], env: &[(&str, &str)]| {
        let mut config = bare_config(env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect());
        config.command = command.into();
        config.args = args.iter().map(|a| (*a).to_owned()).collect();
        launch_env(dir.path(), &config).unwrap().vars.remove("MISE_JAVA_VERSION")
    };
    let home = jdk.to_string_lossy();
    let java_home = [("JAVA_HOME", &*home)];
    assert_eq!(selected("mvn", &["-version"], &java_home), None, "without mise");
    std::fs::create_dir(dir.path().join("mise")).unwrap();
    let chosen = Some(format!("path:{}", if cfg!(windows) { home.replace('\\', "/") } else { home.to_string() }));
    assert_eq!(selected("mvn", &["-version"], &java_home), chosen);
    assert_eq!(selected("gradle", &["build"], &java_home), chosen);
    assert_eq!(selected("mvn -version", &[], &java_home), chosen, "one shell line");
    assert_eq!(selected("\"mvn\" -version", &[], &java_home), chosen, "a quoted program");
    assert_eq!(selected("mvn", &["-version"], &[("JAVA_HOME", "jdk17")]), chosen, "relative to the project");
    // Nothing changes for another tool, without a JDK, or for a folder that is none.
    assert_eq!(selected("java", &["-version"], &java_home), None);
    assert_eq!(selected("mvn-report", &["-version"], &java_home), None);
    assert_eq!(selected("mvn", &["-version"], &[]), None);
    assert_eq!(selected("mvn", &["-version"], &[("JAVA_HOME", "jdk17/bin")]), None);
    let own = [("JAVA_HOME", &*home), ("MISE_JAVA_VERSION", "21")];
    assert_eq!(selected("mvn", &["-version"], &own).as_deref(), Some("21"), "the user's own choice stays");
    ide_core::project_env::set(dir.path(), Vec::new());
}
